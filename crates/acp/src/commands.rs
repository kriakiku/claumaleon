//! Which shell command lines only read: the agent may run those (sandboxed) when the
//! client's [`crate::Permissions`] allow read-only commands.
//!
//! The check is a whitelist over a small shell grammar: words (with `'…'`, `"…"` and `\`
//! quoting), joined by `|`, `&&`, `||` and `;`, plus the redirections `2>/dev/null`,
//! `>/dev/null` and `2>&1`. Anything else refuses the whole line: expansions (`$`, a
//! backtick), other redirections, a lone `&`, a newline, a heredoc, unknown programs and the
//! options of known programs that write (`find -delete`, `sort -o`, `git diff --output`) or
//! run other programs (`find -exec`, `git -c`, `--ext-diff`). It errs towards refusing: a
//! refused command costs the agent a retry, an allowed one that writes costs the user.

/// The longest command line checked; longer ones are refused.
pub const MAX_COMMAND: usize = 4096;

/// Programs that only read, whatever their arguments, apart from those in [`refused_option`].
const READERS: &[&str] = &[
    "basename", "cat", "cd", "cmp", "comm", "cut", "diff", "dirname", "du", "echo", "egrep",
    "false", "fgrep", "file", "find", "git", "grep", "head", "ls", "nl", "pwd", "readlink",
    "realpath", "rg", "sort", "stat", "tail", "test", "tr", "tree", "true", "wc", "which",
];

/// Git subcommands that only read.
const GIT_READERS: &[&str] = &[
    "blame",
    "cat-file",
    "describe",
    "diff",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "rev-list",
    "rev-parse",
    "shortlog",
    "show",
    "status",
];

/// Redirections that write nowhere.
const SAFE_REDIRECTS: &[&str] = &["2>/dev/null", ">/dev/null", "2>&1", "1>/dev/null"];

/// Whether `line` only reads: every command in it is a known reader with no option that
/// writes or runs another program.
pub fn is_read_only(line: &str) -> bool {
    if line.len() > MAX_COMMAND {
        return false;
    }
    let Some(tokens) = tokens(line) else {
        return false;
    };
    let mut command: Vec<&str> = Vec::new();
    let mut any = false;
    for token in &tokens {
        match token {
            Token::Join => {
                if !allowed(&command) {
                    return false;
                }
                command.clear();
            }
            Token::Word(w) => {
                command.push(w);
                any = true;
            }
        }
    }
    any && allowed(&command)
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    /// `|`, `&&`, `||` or `;`.
    Join,
}

/// Splits `line` into words and joins; `None` for anything outside the grammar.
fn tokens(line: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    let mut word: Option<String> = None;
    // Unquoted text of the current word, to tell `2>/dev/null` from `'2>/dev/null'`.
    let mut raw = String::new();
    let end = |word: &mut Option<String>, raw: &mut String, out: &mut Vec<Token>| -> bool {
        if let Some(w) = word.take() {
            if raw.contains('>') || raw.contains('<') {
                // The whole word, unquoted: `2>/dev/null'x'` would write `/dev/nullx`.
                if w != *raw || !SAFE_REDIRECTS.contains(&raw.as_str()) {
                    return false;
                }
            } else {
                out.push(Token::Word(w));
            }
        }
        raw.clear();
        true
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if !end(&mut word, &mut raw, &mut out) {
                    return None;
                }
            }
            '&' if raw.ends_with('>') => {
                // `2>&1`: the `&` belongs to the redirection.
                raw.push(c);
                word.get_or_insert_with(String::new).push(c);
            }
            '|' | ';' | '&' => {
                if !end(&mut word, &mut raw, &mut out) {
                    return None;
                }
                match c {
                    '|' | '&' if chars.peek() == Some(&c) => {
                        chars.next();
                    }
                    '&' => return None,
                    _ => {}
                }
                if matches!(out.last(), None | Some(Token::Join)) {
                    return None;
                }
                out.push(Token::Join);
            }
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c if c.is_control() => return None,
                        c => w.push(c),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '!' => return None,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => w.push(c),
                            c if c.is_control() || c == '`' => return None,
                            c => {
                                w.push('\\');
                                w.push(c);
                            }
                        },
                        c if c.is_control() => return None,
                        c => w.push(c),
                    }
                }
            }
            '\\' => {
                let next = chars.next()?;
                if next.is_control() || next == '`' {
                    return None;
                }
                word.get_or_insert_with(String::new).push(next);
            }
            '$' | '`' | '(' | ')' | '{' | '}' | '!' => return None,
            c if c.is_control() => return None,
            c => {
                raw.push(c);
                word.get_or_insert_with(String::new).push(c);
            }
        }
    }
    if !end(&mut word, &mut raw, &mut out) || matches!(out.last(), Some(Token::Join)) {
        return None;
    }
    Some(out)
}

/// Whether one command (its words) only reads.
fn allowed(words: &[&str]) -> bool {
    let Some((&program, args)) = words.split_first() else {
        return false;
    };
    if !READERS.contains(&program) {
        return false;
    }
    if args.iter().any(|a| refused_option(program, a)) {
        return false;
    }
    if program == "git" {
        // Of the global options only `--no-pager` and `-C <dir>`: `-c`, `--exec-path`,
        // `--git-dir` and the like change what runs.
        let mut rest = args;
        loop {
            match rest {
                ["--no-pager", more @ ..] => rest = more,
                ["-C", _, more @ ..] => rest = more,
                [sub, ..] => return GIT_READERS.contains(sub),
                [] => return false,
            }
        }
    }
    true
}

/// Whether `arg` makes `program` write or run something.
fn refused_option(program: &str, arg: &str) -> bool {
    let long = |names: &[&str]| {
        names
            .iter()
            .any(|n| arg == *n || arg.strip_prefix(n).is_some_and(|r| r.starts_with('=')))
    };
    match program {
        "find" => matches!(
            arg,
            "-delete"
                | "-exec"
                | "-execdir"
                | "-ok"
                | "-okdir"
                | "-fprint"
                | "-fprint0"
                | "-fprintf"
                | "-fls"
        ),
        "sort" => arg.starts_with("-o") || long(&["--output", "--compress-program"]),
        "rg" => long(&["--pre", "--search-zip"]) || arg == "-z",
        "file" => arg.starts_with("-C") || long(&["--compile"]),
        "tree" => arg.starts_with("-o"),
        "git" => {
            long(&[
                "--output",
                "--ext-diff",
                "--open-files-in-pager",
                "--exec",
                "--upload-pack",
                "--receiver-pack",
            ]) || arg.starts_with("-O")
                || arg.starts_with("--output")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn readers_pass() {
        for line in [
            "git log --oneline -20",
            "git -C /p/app --no-pager diff HEAD~3 -- src/lib.rs",
            "git blame -L 10,40 src/main.rs",
            "git show fc1a1af:crates/acp/src/lib.rs | head -50",
            "ls -la crates && find . -name '*.rs' -not -path './target/*' | wc -l",
            "grep -rn 'fn main' src 2>/dev/null || true",
            "cat Cargo.toml; git status --short",
            "grep -n \"a \\\"quoted\\\" b\" x.rs",
            "rg -n 'TODO$' crates 2>&1 | sort | head",
            "cd crates/acp && ls",
            "echo done",
        ] {
            assert!(is_read_only(line), "{line}");
        }
    }

    #[test]
    fn writers_and_tricks_are_refused() {
        for line in [
            "",
            "rm -rf target",
            "touch x",
            "echo hi > notes.md",
            "echo hi >> notes.md",
            "cat a 2> err.log",
            "sort -o out.txt in.txt",
            "sort --output=out.txt in.txt",
            "find . -name '*.rs' -delete",
            "find . -exec rm {} ;",
            "git commit -m x",
            "git checkout main",
            "git -c core.pager=sh log",
            "git --exec-path=/tmp log",
            "git diff --output=/tmp/x",
            "git diff --ext-diff",
            "git grep -Ovim foo",
            "git",
            "ls $(cat x)",
            "ls `id`",
            "echo \"$HOME\"",
            "ls ${HOME}",
            "sleep 100 &",
            "ls\nrm x",
            "cat < /etc/passwd",
            "ls | sh",
            "ls | xargs rm",
            "| ls",
            "ls &&",
            "ls || ; ls",
            "FOO=1 ls",
            "/bin/rm x",
            "bash -c 'ls'",
            "python3 -c 'print(1)'",
            "cargo build",
            "ls 'unterminated",
            "rg --pre=sh x",
            "file -C -m magic",
            "(ls)",
            "!!",
            "cat <<EOF",
            "ls 2>/dev/null'x'",
            "ls 2>/dev/null\\x",
        ] {
            assert!(!is_read_only(line), "{line:?}");
        }
        assert!(!is_read_only(&format!("ls {}", "a".repeat(MAX_COMMAND))));
    }

    #[test]
    fn quoted_redirections_are_words() {
        assert!(is_read_only("grep -n '>' src/lib.rs"));
        assert!(is_read_only("grep -n \"a > b\" src/lib.rs"));
        assert!(is_read_only("grep 'a|b; rm x' src"));
    }

    proptest! {
        #[test]
        fn checking_never_panics(line in "\\PC{0,200}") {
            let _ = is_read_only(&line);
        }
    }
}
