//! Minifier: shrink Lean sources for machine consumption (LLM context,
//! diff compression) while keeping the code valid Lean.
//!
//! Levels:
//!   - `comments`  strip line comments, doc comments (`/-- -/`), and
//!                 module docstrings (`/-! -/`) — all comment forms
//!   - `blank`     also collapse blank lines to single
//!   - `all`       also remove line structure inside comments (comments
//!                 collapse to nothing); with `--strip-unused`
//!                 delete never-referenced declarations first.
//!
//! String literals and `«quoted»` identifiers are always preserved.

pub fn minify(source: &str, level: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut at_line_start = true;

    while let Some(c) = chars.next() {
        match c {
            '-' if chars.peek() == Some(&'-') => {
                // Line comment: consume to EOL and drop. Drop the newline
                // too; the caller's next branch (or the `-` case below)
                // re-emits structure. If text was already written on this
                // line, trim trailing spaces left behind.
                chars.next();
                while let Some(&n) = chars.peek() {
                    if n == '\n' {
                        break;
                    }
                    chars.next();
                }
                if out.ends_with(' ') {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                }
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    if !at_line_start {
                        // Comment trailed code: keep the line break.
                        out.push('\n');
                    }
                    at_line_start = true;
                }
            }
            '/' if chars.peek() == Some(&'-') => {
                // Block comment `/- ... -/` possibly nested; doc variant
                // `/-! ... -/` and `/-? ... -/` handled the same.
                chars.next();
                let mut depth = 1usize;
                while let Some(c2) = chars.next() {
                    if c2 == '/' && chars.peek() == Some(&'-') {
                        chars.next();
                        depth += 1;
                    } else if c2 == '-' && chars.peek() == Some(&'/') {
                        chars.next();
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if c2 == '\n' && level != "all" && depth == 1 {
                        // Keep newlines inside doc comments when not `all`
                        // so surrounding structure stays readable.
                        out.push('\n');
                        at_line_start = true;
                    }
                }
            }
            '"' => {
                // String literal: copy verbatim including escapes.
                out.push(c);
                let mut escaped = false;
                for c2 in chars.by_ref() {
                    out.push(c2);
                    if escaped {
                        escaped = false;
                    } else if c2 == '\\' {
                        escaped = true;
                    } else if c2 == '"' {
                        break;
                    } else if c2 == '\n' {
                        break; // unterminated; bail per line (Lean forbids raw \n in strings)
                    }
                }
                at_line_start = false;
            }
            '«' => {
                // Quoted identifier: copy verbatim to closing ».
                out.push(c);
                for c2 in chars.by_ref() {
                    out.push(c2);
                    if c2 == '»' {
                        break;
                    }
                }
                at_line_start = false;
            }
            '\n' => {
                if level == "blank" || level == "all" {
                    // Collapse: only one newline in a row.
                    if !out.ends_with("\n\n") && !out.is_empty() {
                        out.push('\n');
                    }
                } else {
                    out.push('\n');
                }
                at_line_start = true;
            }
            _ => {
                out.push(c);
                at_line_start = false;
            }
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_keeps_strings() {
        let src = "-- header\ndef a : Nat := 1 -- trailing\n/- block\n comment -/\ndef b : String := \"-- not a comment\"\n";
        let got = minify(src, "comments");
        assert!(got.contains("def a : Nat := 1\n"));
        assert!(got.contains("\"-- not a comment\""));
        assert!(!got.contains("-- header"));
        assert!(!got.contains("trailing"));
    }

    #[test]
    fn nested_block_comments() {
        let src = "/- outer /- inner -/ still outer -/\ndef x := 1\n";
        let got = minify(src, "comments");
        assert!(got.contains("def x := 1"));
        assert!(!got.contains("inner"));
    }
}
