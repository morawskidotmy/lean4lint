# lean4lint

An extremely fast Lean 4 linter, formatter, and minifier — a ruff-style
single binary built in Rust on tree-sitter.

Inspired by [ruff](https://github.com/astral-sh/ruff)'s design
(one Rust binary, tree-sitter parsing, autofix, ruff-style diagnostic
codes), [LeanLint](https://github.com/FrederickPu/LeanLint) (Lean-side
lint registration), and
[lean-fmt](https://github.com/jcreinhold/lean-fmt) (conservative
formatting philosophy). Unlike both Lean-native tools, lean4lint needs
no Lean toolchain installed: it parses Lean 4 directly with the
[tree-sitter-lean](https://github.com/Julian/tree-sitter-lean) grammar.

## Install

```sh
cargo install --path .
```

## Usage

```sh
# Lint a file or directory tree
lean4lint check Mathlib/

# Lint and apply safe fixes (trailing whitespace, blank runs, unused imports)
lean4lint check Mathlib/ --fix

# Aggressively find AND delete never-referenced declarations
lean4lint check Mathlib/ --strip-unused
lean4lint check Mathlib/ --fix --strip-unused

# Conservative whitespace formatter (never touches token structure)
lean4lint fmt src/
lean4lint fmt --check src/     # CI mode: exit 1 if dirty

# Minify: strip comments, docstrings, blank lines
lean4lint min --level comments File.lean    # strip all comment forms (incl. /-- -/ and /-! -/)
lean4lint min --level blank File.lean       # + collapse blank lines
lean4lint min --level all File.lean         # + collapse comment interior line structure
lean4lint min --strip-unused File.lean      # + delete unused declarations
lean4lint min --in-place --level all src/   # write *.min.lean next to sources
```

## Diagnostics

| Code   | Meaning | Fixable |
|--------|---------|---------|
| U001   | declaration is never referenced | deletion |
| U002   | private declaration is never used | deletion |
| F401   | `import M` appears unused | line deletion |
| F-sorry | proof is unfinished (`sorry`/`admit`) | no (never autofixable — deletion would hide the incompleteness) |
| E402   | `import`/`open` absorbed into the preceding declaration | no (move the command above all declarations) |
| E501   | line too long (`--line-length`, default 100) | no |
| E-PARSE | syntax the grammar doesn't understand; analysis may be incomplete | no |
| W191   | tab character in indentation | via `fmt` (2-space indent) |
| W291   | trailing whitespace | whitespace strip |
| W292   | no newline at end of file | newline add |
| W293   | whitespace-only line | whitespace strip |
| W303   | 3+ consecutive blank lines | collapse |

## Rule provenance

Diagnostic codes follow [ruff](https://docs.astral.sh/ruff/rules/)
conventions (F = Pyflakes-style correctness, E/W = pycodestyle-style,
U = lean4lint-specific unused-code rules). The full ruff→Lean mapping,
including rules considered and rejected, is in
[docs/RUFF_TRANSLATION.md](docs/RUFF_TRANSLATION.md).

## How unused-declaration detection works

Every declaration contributes its name at a byte position; every
identifier occurrence in the project is a reference at a byte position.

A declaration is **used** when its name is referenced:
- in another file, or
- in the same file at any position other than its own definition site.

Dotted references (`Namespace.lemma`, `.field`) count for every dotted
component, so `Order.zorn0` uses `zorn0`.

Conservative escape hatches (no false deletions):
- **Entry points**: files containing `#eval`/`#check`/`#print`/`def main`
  root all their declarations — scratch files exercise everything.
- **Anonymous declarations** (`example`, nameless `instance`) are never
  flagged.
- **`mutual` blocks** are analyzed as a group; members referencing each
  other keep each other alive.
- **Public API**: without `--strip-unused`, only private declarations
  and declarations in import-free script files are flagged. Public
  declarations in library files are the file's API and survive.
- **Unknown syntax** produces `E-PARSE` and disables deletion-quality
  guarantees for that file rather than guessing.

Deleting `wrapper` (which was the only referencer of `used1`) can orphan
`used1` — run `--fix --strip-unused` twice; the second pass sees the new
state. This keeps the analyzer single-pass and fast; a fixed-point mode
is planned.

## Performance

Parsing is tree-sitter (incremental, C-speed); analysis is a linear
scan plus hash lookups; files are linted in parallel with rayon.
The mathlib4 `Mathlib/Order` subtree (335 files, ~43k lines) lints in
well under a second on a laptop.

## Accuracy notes

lean4lint is a *syntax-level* tool. It does not elaborate terms, so:
- it cannot see that `Foo.bar` is used via dot-notation on an *instance
  of* `Foo` when the instance is anonymous (syntax `x.bar` contributes
  `bar` — handled; instance-level resolution is not),
- tactic-produced references (e.g. `exact ⟨Foo.mk, _⟩` is fine, but
  `simp [Foo.mk]` is fine too since it's syntactic),
- `@[implemented_by]`, `@[extern]`, and macro-generated references are
  invisible,
- references that appear only inside a parse-error region are
  invisible (analysis skips those regions).

Declarations carrying `@[...]` attributes (e.g. `@[simp]`, `@[ext]`)
are **never** flagged or deleted: they are referenced through
elaboration (simp sets, ext lemmas) that syntax-level analysis cannot
see. Named `instance`s are exempt for the same reason.

`--fix` behavior:
- applies every *fixable* diagnostic and iterates to a fixed point
  (removals can orphan further declarations; bounded at 32 rounds),
- reports the **final** state and exits 1 while any diagnostic
  remains (ruff semantics),
- never removes `public import` lines (API surface) or imports whose
  module source is outside the analyzed tree,
- CRLF line endings are preserved through `fmt` and `check --fix`;
  the tool never converts a file's line-ending convention,
- a file whose every declaration is removed becomes empty (no stray
  whitespace).

Flagged-but-actually-used declarations are possible in metaprogramming-
heavy files — check the `E-PARSE` list first, and review before running
`--fix --strip-unused` on such code.

## Testing

```sh
cargo test                # unit + CLI integration tests
python3 /tmp/opencode/smoke.py   # mathlib4 corpus smoke (if cloned)
```

## License

AGPL-3.0-or-later — see [LICENSE](LICENSE).
