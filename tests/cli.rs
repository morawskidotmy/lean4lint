//! End-to-end CLI tests using curated fixtures.
//!
//! Coverage map (what guards what):
//! - unused_decl_flagged_and_fixed      — U001 flag+fix, transitive dead code
//! - public_api_in_imported_file        — library/script mode split
//! - cross_file_import_resolution       — F401 project-mode, exit codes
//! - dotted_reference_counts_as_use     — `Ns.member` component crediting
//! - mutual_group_kept_atomic           — mutual members not false-positived
//! - private_decl_flagged_u002          — U002 path, library default
//! - whitespace_rule_codes              — W191/E501/W303/W292 presence
//! - fix_unused_import_with_trailing_ws — splice overlap safety (W291+F401)
//! - example_and_instance_never_flagged — anonymous decls
//! - fmt_and_min                        — formatter + minifier basics
//! - cli_error_paths                    — gather/fmt --check exit codes
//! - minify_mathlib_smoke               — line preservation on real corpus
//! - sorry_lint/admit/no-fp             — F-sorry: unfinished-proof detection,
//!   never fixable, no false positives on clean proofs or strings
//! - absorbed_import_flagged_e402       — E402 for absorbed import/open +
//!   fix-safety: the absorbed line must survive --fix (sweep-guard interplay)

use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_lean4lint")
}

fn run(args: &[&str], cwd: &str) -> (String, i32) {
    let out = Command::new(bin())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("failed to run lean4lint");
    (
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        out.status.code().unwrap_or(-1),
    )
}

fn tmpdir(name: &str) -> String {
    // pid suffix: two concurrent test runs (dev + CI, two worktrees)
    // must not delete each other's fixtures.
    let d = format!(
        "{}/lean4lint-test-{name}-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn unused_decl_flagged_and_fixed() {
    let d = tmpdir("unused");
    std::fs::write(
        format!("{}/A.lean", d),
        "def used1 : Nat := 1\ndef unusedHelper : Nat := 2\ndef wrapper : Nat := used1\n",
    )
    .unwrap();
    // No imports => script mode: ALL unreferenced decls flagged (U001).
    // `wrapper` is unreferenced (its body using used1 doesn't count);
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 1);
    assert!(out.contains("U001"), "missing U001 in:\n{out}");
    assert!(out.contains("unusedHelper"));
    assert!(out.contains("`wrapper`"), "wrapper should be flagged:\n{out}");
    // Fix iterates to a fixed point: after wrapper dies, nothing
    // references used1 either — the file empties. Correct transitive
    // dead-code semantics for a file with no entry point.
    let (_, code2) = run(&["check", ".", "--fix", "--strip-unused"], &d);
    assert_eq!(code2, 0);
    let fixed = std::fs::read_to_string(format!("{}/A.lean", d)).unwrap();
    assert!(!fixed.contains("unusedHelper"), "not removed:\n{fixed}");
    assert!(!fixed.contains("def wrapper"), "not removed:\n{fixed}");
    assert!(!fixed.contains("def used1"), "orphaned used1 not removed:\n{fixed}");
}

#[test]
fn public_api_in_imported_file_not_flagged() {
    let d = tmpdir("api");
    std::fs::write(format!("{}/Defs.lean", d), "def helper : Nat := 42\n").unwrap();
    std::fs::write(
        format!("{}/Use.lean", d),
        "import Defs\ntheorem t : Nat := helper\n",
    )
    .unwrap();
    // Project mode: helper is referenced from Use.lean; t is
    // unreferenced but Use.lean imports (library file), so only
    // private decls are flagged by default.
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 0, "false positive:\n{out}");
}

#[test]
fn cross_file_import_resolution() {
    let d = tmpdir("imp");
    std::fs::write(format!("{}/Defs.lean", d), "def helper : Nat := 42\n").unwrap();
    std::fs::write(
        format!("{}/Use.lean", d),
        "import Defs\nimport Missing.Stuff\ntheorem t : Nat := helper\n",
    )
    .unwrap();
    let (out, code) = run(&["check", "."], &d);
    // Pre-fix: F401 present => exit 1.
    assert_eq!(code, 1, "lint failure must exit 1:\n{out}");
    assert!(out.contains("Missing.Stuff"), "missing F401 for Missing.Stuff:\n{out}");
    assert!(
        !out.contains("`import Defs` appears unused"),
        "used import flagged:\n{out}"
    );
    let (out2, code2) = run(&["check", ".", "--fix"], &d);
    // External import remains (never auto-removed) and nothing was
    // fixable → no "Fixed" output, pre-fix report stands, exit 1
    // (ruff semantics: unfixable diagnostics = failure).
    assert_eq!(code2, 1, "--fix must exit 1 while unfixable diags remain:\n{out2}");
    assert!(
        out2.contains("Missing.Stuff"),
        "final report must show the remaining diag:\n{out2}"
    );
    let fixed = std::fs::read_to_string(format!("{}/Use.lean", d)).unwrap();
    assert!(fixed.contains("import Defs"), "removed used import:\n{fixed}");
    // Missing.Stuff is external (source not in the project): flagged but
    // NEVER auto-removed — name heuristics can't prove disuse safely.
    assert!(
        fixed.contains("import Missing.Stuff"),
        "external import auto-removed (unsafe):\n{fixed}"
    );
}

#[test]
fn dotted_reference_counts_as_use() {
    let d = tmpdir("dot");
    std::fs::write(format!("{}/Defs.lean", d), "def helper : Nat := 42\n").unwrap();
    // Qualified-only usage: `Defs.helper` must credit `helper`.
    std::fs::write(
        format!("{}/Use.lean", d),
        "import Defs\ntheorem t : Nat := Defs.helper\n",
    )
    .unwrap();
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 0, "dotted ref not credited:\n{out}");
}

#[test]
fn mutual_group_kept_atomic() {
    let d = tmpdir("mutual");
    std::fs::write(
        format!("{}/M.lean", d),
        "mutual\ndef isEven (n : Nat) : Bool := match n with | 0 => true | n+1 => isOdd n\ndef isOdd (n : Nat) : Bool := match n with | 0 => false | n+1 => isEven n\nend\ntheorem both : Bool := isEven 2 && isOdd 3\n",
    )
    .unwrap();
    // Script file (no imports): `both` is unreferenced => flagged U001,
    // exactly once. Mutual members reference each other => NOT flagged.
    // Asserting the positive also pins that the parse succeeded at all
    // (a grammar regression would flag 0 or 3 decls, not exactly 1).
    let (out, _code) = run(&["check", "."], &d);
    assert!(
        out.contains("`both`"),
        "unreferenced `both` not flagged:\n{out}"
    );
    assert_eq!(
        out.matches("U001").count(),
        1,
        "expected exactly one U001 (both), mutual members must not be flagged:\n{out}"
    );
}

#[test]
fn fix_leaves_untouched_files_byte_identical() {
    // A CRLF file whose only diagnostics are NOT fixable without
    // --strip-unused keeps its U001s (public decls in a library-style
    // file are conservative-only); the file itself must NOT be
    // rewritten (no silent CRLF->LF normalization, no spurious
    // "Fixed"). Note: --fix DOES remove script-file decls by design,
    // so use an import line to make this a library file.
    let d = tmpdir("crlf");
    std::fs::write(
        format!("{}/A.lean", d),
        b"import Foo\r\ndef a := 1\r\ndef b := 2\r\n",
    )
    .unwrap();
    let (out, _code) = run(&["check", ".", "--fix"], &d);
    // `import Foo` is external (Foo.lean doesn't exist): flagged F401
    // but NEVER auto-removed; `a`/`b` are public in a file WITH an
    // import → not flagged without --strip-unused. Nothing fixable.
    assert!(!out.contains("Fixed"), "no fix should happen:\n{out}");
    let bytes = std::fs::read(format!("{}/A.lean", d)).unwrap();
    assert_eq!(
        bytes,
        b"import Foo\r\ndef a := 1\r\ndef b := 2\r\n",
        "file with no fixable diagnostics was rewritten"
    );
}

#[test]
fn fix_blank_collapse_does_not_shift_deletion_target() {
    // Regression: blank-run collapse (W303) shifted lines between
    // diagnostics and the decl-removal pass, deleting the WRONG decl
    // (`c` deleted instead of `b`).
    let d = tmpdir("rowshift");
    std::fs::write(format!("{}/A.lean", d), "def t := 1\n\n\n\ndef b := 2\ndef c := 3\n").unwrap();
    std::fs::write(format!("{}/Z.lean", d), "import A\n#check t\n#check c\n").unwrap();
    let (_, code) = run(&["check", ".", "--fix", "--strip-unused"], &d);
    assert_eq!(code, 0);
    let a = std::fs::read_to_string(format!("{}/A.lean", d)).unwrap();
    assert!(a.contains("def c := 3"), "used decl `c` deleted (row shift):\n{a}");
    assert!(!a.contains("def b"), "unused decl `b` kept:\n{a}");
}

#[test]
fn attributed_decls_never_flagged() {
    // @[simp]/@[ext] users are referenced through elaboration (simp
    // sets), invisible to syntax analysis — never flagged, never
    // deleted, even when privately scoped with zero textual refs.
    let d = tmpdir("simpattr");
    std::fs::write(
        format!("{}/D.lean", d),
        "import Foo\n@[simp]\nprivate theorem lemma : True := trivial\ndef pub : Nat := 1\n",
    )
    .unwrap();
    let (out, _code) = run(&["check", ".", "--fix"], &d);
    assert!(
        !out.contains("lemma"),
        "attributed private decl flagged:\n{out}"
    );
    let fixed = std::fs::read_to_string(format!("{}/D.lean", d)).unwrap();
    assert!(
        fixed.contains("@[simp]"),
        "attributed decl deleted:\n{fixed}"
    );
}

#[test]
fn crlf_line_offsets_not_desynced() {
    // Regression: line_range used lines() which drops the CR, shifting
    // every fix on line >= 2 by one byte per preceding line — a real
    // character was deleted from `:= 2`.
    let d = tmpdir("crlffix");
    std::fs::write(
        format!("{}/A.lean", d),
        b"def a := 1\r\n#check a\r\n#check a\r\n#check a\r\ndef b := 2  \r\n#check b\r\n",
    )
    .unwrap();
    let (_, _code) = run(&["check", ".", "--fix"], &d);
    let fixed = std::fs::read(format!("{}/A.lean", d)).unwrap();
    let s = String::from_utf8_lossy(&fixed).to_string();
    assert!(
        s.contains("def b := 2"),
        "character deleted by CRLF-desynced fix: {fixed:?}"
    );
}

#[test]
fn w291_on_crlf_actually_trims_and_resolves() {
    // Regression: trim_end_matches([' ', '\t']) stopped at the CRLF's
    // '\r', making the W291 fix a zero-width no-op that never resolved.
    let d = tmpdir("w291crlf");
    std::fs::write(format!("{}/A.lean", d), b"#check a\r\ndef a := 1  \r\n").unwrap();
    let (out, code) = run(&["check", ".", "--fix"], &d);
    assert_eq!(code, 0, "fix must resolve W291 entirely:\n{out}");
    let fixed = std::fs::read(format!("{}/A.lean", d)).unwrap();
    // Trailing spaces gone, CR terminator preserved.
    assert!(
        fixed.ends_with(b"def a := 1\r\n"),
        "trailing spaces not stripped, CR not preserved: {fixed:?}"
    );
}


#[test]
fn mutual_with_named_end_keeps_end() {
    // A `mutual` closes with a BARE `end`; a named `end Foo` belongs
    // to a namespace. Whole-block removal must not consume it.
    let d = tmpdir("namedend");
    std::fs::write(
        format!("{}/M.lean", d),
        "mutual\ndef a : Nat := 0\ndef b : Nat := 1\nend Foo\ndef c : Nat := 2\n",
    )
    .unwrap();
    let (_, _code) = run(&["check", ".", "--fix", "--strip-unused"], &d);
    let fixed = std::fs::read_to_string(format!("{}/M.lean", d)).unwrap();
    // Invalid input: the named end stays for balance, the mutual
    // keyword and dead members go.
    assert!(!fixed.contains("mutual"), "mutual kept:\n{fixed}");
    assert!(fixed.contains("end Foo"), "named end consumed:\n{fixed}");
}

#[test]
fn nested_mutual_whole_block_removal_no_panic() {
    // Regression: nested `mutual` blocks (parse-recovery artifact) used
    // to panic (index out of range) when both whole-block edits fired.
    let d = tmpdir("nestmut");
    std::fs::write(
        format!("{}/M.lean", d),
        "mutual\ndef p : Nat := 0\nmutual\ndef q : Nat := 0\nend\nend\n",
    )
    .unwrap();
    let (_, code) = run(&["check", ".", "--fix", "--strip-unused"], &d);
    assert_eq!(code, 0, "must not panic");
    let fixed = std::fs::read_to_string(format!("{}/M.lean", d)).unwrap();
    assert_eq!(fixed, "", "nested mutual not fully removed:\n{fixed}");
}

#[test]
fn mutual_all_members_deleted_removes_skeleton() {
    // Regression: deleting every member of a `mutual` block used to
    // leave an unparsable `mutual\nend` skeleton.
    let d = tmpdir("mutskel");
    std::fs::write(
        format!("{}/M.lean", d),
        "mutual\ndef unusedA : Nat := 1\ndef unusedB : Nat := unusedA\nend\ntheorem keep : Bool := true\n",
    )
    .unwrap();
    // NOTE: `keep` is itself unreferenced in this script file, so it's
    // flagged too; the fixed point empties the file. To test the
    // skeleton specifically, keep must be REFERENCED — use a second
    // file referencing it.
    // #eval roots Use.lean's decls: `u` stays live, anchoring `keep`.
    std::fs::write(format!("{}/Use.lean", d), "import M\ntheorem u : Bool := keep\n#eval u\n").unwrap();
    let (_, code) = run(&["check", ".", "--fix", "--strip-unused"], &d);
    assert_eq!(code, 0);
    let fixed = std::fs::read_to_string(format!("{}/M.lean", d)).unwrap();
    assert!(
        !fixed.contains("mutual"),
        "mutual skeleton left behind:\n{fixed}"
    );
    assert!(
        fixed.contains("theorem keep"),
        "kept decl damaged:\n{fixed}"
    );
}

#[test]
fn private_decl_flagged_u002() {
    let d = tmpdir("priv");
    std::fs::write(
        format!("{}/L.lean", d),
        "import Foo\nprivate def hidden : Nat := 1\ndef visible : Nat := 2\n",
    )
    .unwrap();
    // Library file (has imports): private unreferenced decls => U002;
    // public decls survive by default.
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 1);
    assert!(out.contains("U002"), "private decl not flagged U002:\n{out}");
    assert!(out.contains("hidden"));
    assert!(!out.contains("visible"), "public decl flagged by default:\n{out}");
}

#[test]
fn whitespace_rule_codes() {
    let d = tmpdir("ws");
    // Tab indent (W191), 101+ char line (E501), 3+ blank run (W303),
    // no trailing newline (W292).
    let long_line = format!("\tdef x : Nat := {}\n", "1".repeat(90));
    std::fs::write(
        format!("{}/W.lean", d),
        format!("{long_line}\n\n\ndef y := 2"),
    )
    .unwrap();
    let (out, code) = run(&["check", "W.lean"], &d);
    assert_eq!(code, 1);
    for c in ["W191", "E501", "W303", "W292"] {
        assert!(out.contains(c), "missing {c}:\n{out}");
    }
}

#[test]
fn fix_unused_import_with_trailing_ws() {
    // Regression: W291 (trim) + F401 (line delete) on the same line
    // used to overlap-splice and corrupt the next line. Foo.lean exists
    // so the import resolves (resolvable imports are the fixable kind).
    let d = tmpdir("impws");
    std::fs::write(format!("{}/Foo.lean", d), "def unused : Nat := 0\n").unwrap();
    std::fs::write(format!("{}/A.lean", d), "import Foo   \ndef x := 1\n").unwrap();
    let (out, code) = run(&["check", ".", "--fix"], &d);
    // The import + trailing ws are fixed; script-file decls (`x`,
    // `unused`) are also removed now (conservative U001, ruff
    // semantics: --fix applies every fixable diagnostic) → exit 0.
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("0 remaining"), "final report:\n{out}");
    let fixed = std::fs::read_to_string(format!("{}/A.lean", d)).unwrap();
    assert_eq!(fixed, "", "corrupted by overlapping edits");
}

#[test]
fn example_and_instance_never_flagged() {
    let d = tmpdir("anon");
    std::fs::write(
        format!("{}/I.lean", d),
        "example : Nat := 1\nclass Foo where bar : Nat\ninstance : Foo where bar := 1\n",
    )
    .unwrap();
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 0, "anonymous decls flagged:\n{out}");
}

#[test]
fn fmt_and_min() {
    let d = tmpdir("fm");
    let src = "def  a : Nat := 1   \n\n\n\n\ndef  b : String := \"keep -- me\"\n";
    std::fs::write(format!("{}/F.lean", d), src).unwrap();
    let (_, code) = run(&["fmt", "--check", "F.lean"], &d);
    assert_eq!(code, 1, "fmt --check should flag dirty file");
    let (_, _) = run(&["fmt", "F.lean"], &d);
    let formatted = std::fs::read_to_string(format!("{}/F.lean", d)).unwrap();
    assert_eq!(
        formatted,
        "def  a : Nat := 1\n\n\ndef  b : String := \"keep -- me\"\n"
    );
    let (out, _) = run(&["min", "--level", "comments", "F.lean"], &d);
    assert!(
        out.contains("def  b : String := \"keep -- me\""),
        "string damaged:\n{out}"
    );
    let (out2, _) = run(&["min", "--level", "blank", "F.lean"], &d);
    assert!(!out2.contains("\n\n\n"), "blank run survived:\n{out2}");
}

#[test]
fn cli_error_paths() {
    let d = tmpdir("clierr");
    // Empty dir: no .lean files => error.
    assert_ne!(run(&["check", "."], &d).1, 0, "empty dir must fail");
    // Non-lean file argument.
    std::fs::write(format!("{}/x.txt", d), "hi").unwrap();
    assert_ne!(run(&["check", "x.txt"], &d).1, 0, "non-lean must fail");
    // Missing file.
    assert_ne!(run(&["check", "nope.lean"], &d).1, 0, "missing must fail");
    // fmt --check on a CLEAN file must exit 0 (CI-breaker if inverted).
    std::fs::write(format!("{}/ok.lean", d), "def a := 1\n").unwrap();
    assert_eq!(
        run(&["fmt", "--check", "ok.lean"], &d).1,
        0,
        "fmt --check clean file must exit 0"
    );
}

#[test]
fn minify_mathlib_smoke() {
    // Minifier contract: line-preserving outside comments/blanks. Every
    // non-blank, non-comment source line must survive verbatim.
    const PATH: &str = "/tmp/opencode/mathlib4/Mathlib/Order/Basic.lean";
    let Ok(src) = std::fs::read_to_string(PATH) else {
        eprintln!("SKIP: mathlib corpus not found at {PATH}");
        return;
    };
    let d = tmpdir("mmsmoke");
    std::fs::write(format!("{}/Basic.lean", d), &src).unwrap();
    let (out, code) = run(&["min", "--level", "blank", "Basic.lean"], &d);
    assert_eq!(code, 0, "{out}");
    // Filter out content lines: blanks, `--` line comments, and lines
    // inside `/- ... -/` block comments (block state tracked across
    // lines; single-line `/-- doc -/` and `/-! doc -/` are comments too).
    let mut in_block = false;
    let mut content: Vec<&str> = Vec::new();
    for l in src.lines() {
        let mut rest = l;
        let mut has_content = false;
        loop {
            if in_block {
                match rest.find("-/") {
                    Some(i) => {
                        in_block = false;
                        rest = &rest[i + 2..];
                    }
                    None => break, // whole line inside a block comment
                }
            } else if rest.trim_start().starts_with("--") {
                break; // line comment: no content from here
            } else {
                match rest.find("/-") {
                    Some(i) => {
                        has_content |= !rest[..i].trim().is_empty();
                        in_block = true;
                        rest = &rest[i + 2..];
                    }
                    None => {
                        has_content |= !rest.trim().is_empty();
                        break;
                    }
                }
            }
        }
        if has_content {
            content.push(l);
        }
    }
    let missing: Vec<&str> = content
        .iter()
        .copied()
        // Lines whose only non-attribute tail is a line comment survive
        // as their attribute prefix; check the pre-comment prefix. Skip
        // lines that are entirely a comment (prefix empty after trim).
        .filter_map(|l| {
            let prefix = l.split("--").next().unwrap_or(l).trim_end();
            if prefix.is_empty() { None } else { Some(prefix) }
        })
        .filter(|prefix| !out.contains(prefix))
        .collect();
    assert!(
        missing.is_empty(),
        "minifier dropped/altered {} lines, e.g. {:?}",
        missing.len(),
        missing.first()
    );
}

// ---------------------------------------------------------------------------
// New rules: F-sorry (unfinished proofs) and E402 (absorbed import/open)
// ---------------------------------------------------------------------------

#[test]
fn sorry_lint_flagged_and_not_fixable() {
    let d = tmpdir("sry");
    // A sorry-only theorem in a script file: the sorry is flagged
    // F-sorry, and the theorem itself is U001 — but --fix must NOT
    // delete the declaration, because its node overlaps the F-sorry
    // token and deletion would hide the unfinished proof.
    std::fs::write(format!("{}/s.lean", d), "theorem t : True := sorry\n").unwrap();
    let (out, code) = run(&["check", "s.lean"], &d);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("F-sorry"), "{out}");
    assert!(out.contains("unfinished"), "{out}");
    let (_, _) = run(&["check", "s.lean", "--fix"], &d);
    let after = std::fs::read_to_string(format!("{}/s.lean", d)).unwrap();
    assert_eq!(
        after,
        "theorem t : True := sorry\n",
        "--fix deleted a sorry-carrying declaration"
    );
}

#[test]
fn admit_flagged_as_sorry() {
    let d = tmpdir("admit");
    std::fs::write(format!("{}/a.lean", d), "theorem t : True := by admit\n").unwrap();
    let (out, _) = run(&["check", "a.lean"], &d);
    assert!(out.contains("F-sorry"), "{out}");
}

#[test]
fn no_sorry_false_positive_on_clean_proofs() {
    let d = tmpdir("clean");
    std::fs::write(
        format!("{}/c.lean", d),
        "theorem t : True := trivial\n\ndef s : String := \"sorry in string\"\n",
    )
    .unwrap();
    let (out, _) = run(&["check", "c.lean"], &d);
    assert!(!out.contains("F-sorry"), "{out}");
}

#[test]
fn absorbed_import_flagged_e402() {
    let d = tmpdir("e402");
    // `import Foo` after a decl is absorbed into the decl's app node:
    // flagged, and --fix must NOT sweep it away with a decl deletion.
    std::fs::write(format!("{}/a.lean", d), "theorem t : Nat := 1\nimport Foo\n").unwrap();
    let (out, code) = run(&["check", "a.lean"], &d);
    assert!(out.contains("E402"), "{out}");
    assert!(out.contains("absorbed"), "{out}");
    assert_eq!(code, 1);
    let (_, _) = run(&["check", "a.lean", "--fix", "--strip-unused"], &d);
    let after = std::fs::read_to_string(format!("{}/a.lean", d)).unwrap();
    assert!(after.contains("import Foo"), "absorbed import swept by fix:\n{after}");

    // Top-level import must NOT flag E402.
    let d2 = tmpdir("e402clean");
    std::fs::write(format!("{}/b.lean", d2), "import Foo\n\ndef a : Nat := 1\n").unwrap();
    let (out2, _) = run(&["check", "b.lean"], &d2);
    assert!(!out2.contains("E402"), "{out2}");
}
