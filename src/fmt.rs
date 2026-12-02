//! Formatter: whitespace-level, semantics-preserving.
//! - Tabs in indentation → 2 spaces
//! - Trailing whitespace removed
//! - Exactly one trailing newline
//! - 3+ consecutive blank lines → 2
//!
//! Deliberately conservative: unlike lean-fmt (which uses Lean's own
//! pretty-printer), this never touches token structure, so it cannot
//! break valid code. Proof bodies, string literals, and comments are
//! left byte-identical apart from trailing whitespace.

/// Format a Lean source file. Returns the formatted source.
/// CRLF-aware: each line's original terminator (`\r\n` or `\n`) is
/// preserved — a whitespace-only formatter must never silently change
/// a file's line-ending convention.
pub fn format_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len() + 16);
    let mut blank = 0usize;
    let mut wrote_any = false;
    let mut last_content_end = 0usize;
    for part in source.split('\n') {
        let had_cr = part.ends_with('\r');
        let line = if had_cr { &part[..part.len() - 1] } else { part };
        // Replace tab indentation with 2-space units, strip trailing ws.
        let indent_end = line.len() - line.trim_start_matches([' ', '\t']).len();
        let indent = &line[..indent_end];
        let rest = &line[indent_end..];
        let indent_fixed: String = indent
            .chars()
            .map(|c| if c == '\t' { "  ".to_string() } else { c.to_string() })
            .collect();

        if rest.is_empty() {
            blank += 1;
            // Emit at most 2 consecutive blank lines; trailing blanks at
            // EOF are trimmed after the loop (W391 semantics).
            if blank <= 2 && wrote_any {
                if had_cr {
                    out.push('\r');
                }
                out.push('\n');
            }
            continue;
        }
        // This line has content: any blanks we emitted after it become
        // trailing only if no content follows — track and trim at end.
        blank = 0;
        out.push_str(&indent_fixed);
        out.push_str(rest.trim_end());
        if had_cr {
            out.push('\r');
        }
        out.push('\n');
        wrote_any = true;
        last_content_end = out.len();
    }
    if last_content_end < out.len() {
        out.truncate(last_content_end);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_ws_and_tabs() {
        let src = "def f : Nat := 1   \n\tnested\t\n";
        let got = format_source(src);
        assert_eq!(got, "def f : Nat := 1\n  nested\n");
    }

    #[test]
    fn blank_runs() {
        let src = "def a := 1\n\n\n\n\ndef b := 2\n";
        assert_eq!(format_source(src), "def a := 1\n\n\ndef b := 2\n");
    }

    #[test]
    fn eof_newline() {
        assert_eq!(format_source("def x := 1"), "def x := 1\n");
    }

    #[test]
    fn trailing_blank_lines_stripped() {
        // W391 semantics: exactly one trailing newline at EOF.
        assert_eq!(format_source("def a := 1\n\n\n\n"), "def a := 1\n");
        assert_eq!(format_source("def a := 1\n\n\n\ndef b := 2\n\n"), "def a := 1\n\n\ndef b := 2\n");
    }
}
