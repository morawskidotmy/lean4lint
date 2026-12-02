//! End-to-end CLI tests using curated fixtures.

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
    let d = format!("{}/lean4lint-test-{name}", std::env::temp_dir().display());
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
    // Default (non-aggressive): private decls and import-free script
    // files get flagged. This file has no imports => script mode.
    let (out, code) = run(&["check", "."], &d);
    assert_eq!(code, 1);
    assert!(out.contains("U001"), "missing U001 in:\n{out}");
    assert!(out.contains("unusedHelper"));
    // `wrapper` is unreferenced too (its body using used1 doesn't count);
    // deleting it is correct — used1 survives as it's referenced by wrapper.
    assert!(out.contains("`wrapper`"), "wrapper should be flagged:\n{out}");
    // Aggressive fix removes both wrapper and unusedHelper. Fixing
    // iterates to a fixed point: after wrapper dies, nothing references
    // used1 either, so all three go — the file becomes empty. That is
    // the correct transitive dead-code semantics for a file with no
    // entry point.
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
    // Project mode: Defs.lean's helper is referenced from Use.lean; t is
    // unreferenced but Use.lean imports something (library file), so
    // only private decls are flagged by default.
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
    // `import Defs` is used (helper referenced); `Missing.Stuff` is not
    // a project file and its components never referenced => F401.
    let (out, code) = run(&["check", "."], &d);
    assert!(out.contains("Missing.Stuff"), "missing F401 for Missing.Stuff:\n{out}");
    assert!(
        !out.contains("`import Defs` appears unused"),
        "used import flagged:\n{out}"
    );
    let _ = code;
    // Fix removes only the unused import.
    let (_, _) = run(&["check", ".", "--fix"], &d);
    let fixed = std::fs::read_to_string(format!("{}/Use.lean", d)).unwrap();
    assert!(fixed.contains("import Defs"), "removed used import:\n{fixed}");
    assert!(!fixed.contains("Missing.Stuff"), "kept unused import:\n{fixed}");
}

#[test]
fn mutual_group_kept_atomic() {
    let d = tmpdir("mutual");
    std::fs::write(
        format!("{}/M.lean", d),
        "mutual\ndef isEven (n : Nat) : Bool := match n with | 0 => true | n+1 => isOdd n\ndef isOdd (n : Nat) : Bool := match n with | 0 => false | n+1 => isEven n\nend\ntheorem both : Bool := isEven 2 && isOdd 3\n",
    )
    .unwrap();
    // `both` is unreferenced in a script file (no imports) => flagged is
    // CORRECT under script semantics; but mutual members reference each
    // other, so they must NOT be flagged.
    let (out, _code) = run(&["check", "."], &d);
    assert!(
        !out.contains("isEven") && !out.contains("isOdd"),
        "mutual members flagged:\n{out}"
    );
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
    assert!(out.contains("def  b : String := \"keep -- me\""), "string damaged:\n{out}");
    let (out2, _) = run(&["min", "--level", "blank", "F.lean"], &d);
    assert!(!out2.contains("\n\n\n"), "blank run survived:\n{out2}");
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
fn minify_mathlib_smoke() {
    // Minifier must not corrupt a real mathlib file: output stays
    // line-structured and keeps all declaration keywords.
    let src = std::fs::read_to_string("/tmp/opencode/mathlib4/Mathlib/Order/Basic.lean");
    let Ok(src) = src else { return }; // skip if corpus absent
    let d = tmpdir("mmsmoke");
    let p = format!("{}/Basic.lean", d);
    std::fs::write(&p, &src).unwrap();
    let (out, code) = run(&["min", "--level", "blank", &format!("Basic.lean")], &d);
    assert_eq!(code, 0, "{out}");
    let def_count_src = src.matches("\ndef ").count() + src.matches("\ntheorem ").count();
    let def_count_out = out.matches("\ndef ").count() + out.matches("\ntheorem ").count();
    assert_eq!(def_count_src, def_count_out, "minifier lost declarations");
}
