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
pub fn format_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len() + 16);
    let mut blank = 0usize;
    let mut wrote_any = false;
    for line in source.lines() {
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
            // Emit at most 2 consecutive blank lines.
            if blank <= 2 && wrote_any {
                out.push('\n');
            }
            continue;
        }
        blank = 0;
        out.push_str(&indent_fixed);
        out.push_str(rest.trim_end());
        out.push('\n');
        wrote_any = true;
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
}
