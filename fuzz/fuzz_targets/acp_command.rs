#![no_main]

//! A shell command line an ACP agent asks to run, as claumaleon's read-only check judges it.

use claumaleon_acp::commands::is_read_only;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|line: &str| {
    if is_read_only(line) {
        // Whatever passes is one line; without double quotes or escapes, its unquoted part has
        // no substitution and no redirection but the harmless ones.
        assert!(!line.chars().any(|c| c.is_control() && c != '\t'));
        if !line.contains(['"', '\\']) {
            let unquoted = line.split('\'').step_by(2).collect::<String>();
            let rest = ["2>/dev/null", "1>/dev/null", ">/dev/null", "2>&1"]
                .iter()
                .fold(unquoted, |u, r| u.replace(r, " "));
            assert!(!rest.contains(['`', '$', '>', '<', '(']));
        }
    }
});
