//! The usage log: one JSON line per inference request in a private file, the latest records in
//! memory for reports.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use claumaleon_usage::Record;

/// The most records kept, in memory and on disk; older ones are forgotten.
pub const MAX_RECORDS: usize = 50_000;

/// Records older than this are forgotten, in milliseconds (90 days).
pub const RETENTION_MS: u64 = 90 * 24 * 3_600_000;

/// The longest line read back from the file; longer lines are skipped.
const MAX_LINE: usize = 16 * 1024;

/// The largest file read back at start.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Stored usage: a bounded window of records, appended to `path` as they come.
pub struct UsageLog {
    path: Option<PathBuf>,
    records: VecDeque<Record>,
    /// Lines in the file, so it is compacted once it holds twice what is kept.
    lines: usize,
}

impl UsageLog {
    /// A log kept in memory only (tests).
    pub fn memory() -> Self {
        Self {
            path: None,
            records: VecDeque::new(),
            lines: 0,
        }
    }

    /// The log at `path`, read back and pruned: records older than [`RETENTION_MS`] before
    /// `now_ms`, beyond [`MAX_RECORDS`], or unreadable are dropped, and the file is rewritten
    /// when anything was. A missing file is an empty log. Never fails: a log that cannot be read
    /// starts empty and is replaced.
    pub fn open(path: PathBuf, now_ms: u64) -> Self {
        let mut log = Self {
            path: Some(path),
            records: VecDeque::new(),
            lines: 0,
        };
        let (records, lines) = read(log.path.as_deref().unwrap_or(Path::new("")));
        log.lines = lines;
        for r in records {
            log.keep(r);
        }
        log.prune(now_ms);
        if log.records.len() != lines {
            log.compact();
        }
        log
    }

    /// The records kept, oldest first.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.iter()
    }

    /// Adds `record` and appends it to the file. A failed write is logged; the record is still
    /// counted in memory.
    pub fn push(&mut self, record: Record) {
        if let Some(path) = &self.path {
            match append(path, &record) {
                Ok(()) => self.lines += 1,
                Err(e) => tracing::warn!(error = %e.kind(), "usage log not written"),
            }
        }
        let now = record.at_ms;
        self.keep(record);
        if self.lines > 2 * MAX_RECORDS {
            self.prune(now);
            self.compact();
        }
    }

    fn keep(&mut self, record: Record) {
        if self.records.len() == MAX_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back(record);
    }

    fn prune(&mut self, now_ms: u64) {
        let oldest = now_ms.saturating_sub(RETENTION_MS);
        while self.records.front().is_some_and(|r| r.at_ms < oldest) {
            self.records.pop_front();
        }
    }

    /// Rewrites the file with what is kept, atomically and privately.
    fn compact(&mut self) {
        let Some(path) = &self.path else { return };
        let tmp = path.with_extension("jsonl.tmp");
        let _ = fs::remove_file(&tmp);
        let written = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            let mut buf = Vec::new();
            for r in &self.records {
                line(&mut buf, r);
            }
            file.write_all(&buf)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        match written {
            Ok(()) => self.lines = self.records.len(),
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                tracing::warn!(error = %e.kind(), "usage log not compacted");
            }
        }
    }
}

fn line(buf: &mut Vec<u8>, record: &Record) {
    if serde_json::to_writer(&mut *buf, record).is_ok() {
        buf.push(b'\n');
    }
}

fn append(path: &Path, record: &Record) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let mut buf = Vec::with_capacity(256);
    line(&mut buf, record);
    file.write_all(&buf)
}

/// The readable records of the file and how many lines it has. Bounded by [`MAX_FILE_BYTES`]
/// and [`MAX_LINE`].
fn read(path: &Path) -> (Vec<Record>, usize) {
    let Ok(file) = fs::File::open(path) else {
        return (Vec::new(), 0);
    };
    let mut reader = BufReader::new(file.take(MAX_FILE_BYTES));
    let mut records = Vec::new();
    let mut lines = 0;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.last() != Some(&b'\n') && buf.len() > MAX_LINE {
            // Skip the rest of an oversized line.
            let mut rest = Vec::new();
            if reader.read_until(b'\n', &mut rest).is_err() {
                break;
            }
        }
        lines += 1;
        if let Ok(r) = serde_json::from_slice::<Record>(buf.trim_ascii_end()) {
            records.push(r);
            if records.len() > 2 * MAX_RECORDS {
                records.drain(..MAX_RECORDS);
            }
        }
    }
    (records, lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_usage::{TaskKind, Tokens};

    fn record(at_ms: u64) -> Record {
        Record {
            at_ms,
            target: "subscription".into(),
            model: "claude-opus-5-5".into(),
            session: Some("s1".into()),
            project: None,
            kind: TaskKind::Main,
            tokens: Tokens {
                input: 3,
                output: 4,
                ..Tokens::default()
            },
            status: 200,
            duration_ms: 10,
            stop_reason: None,
        }
    }

    #[test]
    fn appends_reads_back_and_prunes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.jsonl");
        let now = RETENTION_MS * 2;
        let mut log = UsageLog::open(path.clone(), now);
        assert_eq!(log.records().count(), 0);
        log.push(record(1));
        log.push(record(now));
        log.push(record(now + 1));
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Garbage and an oversized line are skipped.
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"not json\n").unwrap();
        f.write_all(&vec![b'x'; MAX_LINE * 2]).unwrap();
        f.write_all(b"\n").unwrap();
        drop(f);
        let log = UsageLog::open(path.clone(), now + 2);
        let at: Vec<u64> = log.records().map(|r| r.at_ms).collect();
        assert_eq!(at, [now, now + 1]);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "the file was compacted");
    }

    #[test]
    fn keeps_a_bounded_window() {
        let mut log = UsageLog::memory();
        for i in 0..(MAX_RECORDS as u64 + 10) {
            log.push(record(i));
        }
        assert_eq!(log.records().count(), MAX_RECORDS);
        assert_eq!(log.records().next().unwrap().at_ms, 10);
    }
}
