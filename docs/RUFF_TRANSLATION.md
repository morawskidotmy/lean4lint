# Ruff → lean4lint: rule translation table

A mapping from [ruff](https://docs.astral.sh/ruff/rules/)'s rule catalog
(Pyflakes `F`, pycodestyle `E`/`W`, bugbear `B`, pyupgrade `UP`, and
ruff-native `RUF`) to Lean 4 equivalents, with feasibility notes grounded
in what lean4lint's vendored tree-sitter-lean grammar can actually see
(141 named node types: `binders`, `fun`, `have`, `by`, `interpolated_str`,
`sorry`, `import`, `identifier`, `app`, …).

Legend: **shipped** (already in lean4lint) · **portable** (well-defined on
Lean syntax, implementable with the current grammar) · **semantic**
(requires elaborator info a tree-sitter parser cannot have — Leanside
linter territory, cf. LeanLint's `linter.*` options) · **N/A**
(no Lean analogue).

## Already shipped (ruff codes kept, Lean semantics)

| ruff | rule | lean4lint equivalent |
|------|------|----------------------|
| F401 | unused-import | `F401` — `import M` whose names get no project-local reference. `public import` exempt (it is API). |
| F811 | redefinition-without-use | partial: same-name redeclaration in one namespace scope is visible to the project analysis; not yet a distinct code. |
| E501 | line-too-long | `E501` (`--line-length`, default 100) |
| W191 | tab-indentation | `W191` (fix via `fmt`, not `check --fix`) |
| W291 | trailing-whitespace | `W291` |
| W292 | missing-newline-at-eof | `W292` |
| W293 | blank-line-with-whitespace | `W293` |
| W391 | too-many-newlines-at-eof | `W303`-adjacent: `fmt` trims trailing blanks (W391 semantics), no separate code |
| W505 | doc-line-too-long | not implemented (docstring lines are user-formatted `/-! -/` prose) |
| W605 | invalid-escape-sequence | N/A — Lean strings have no backslash escapes to validate (`interpolated_str` holes are `{...}`) |

## Portable: clean F/E/W translations

### F403/F405 — star-import uncertainty
Python: `from M import *` makes undefined names untraceable.
Lean analogue: `open M` (and `open M hiding …`) brings every exported name
into scope; references to names not locally declared could be
`F405`-flagged "may come from an `open`". A strict mode could flag `open`
itself (F403). Feasible: `open` is a grammar node; the reference set is
already collected. Low priority — Lean's `open` is far more scoped and
conventional than Python's star-import.

### F841 — unused-variable → unused binder
Python: local assigned but never used.
Lean analogue, verified against parse shapes:
- **Function binders** (`binders` node): `def f (x : Nat) := 1` — `x`
  never appears in the body. Renameable to `_x` (Lean's convention for
  intentionally-unused binders) rather than deleted.
- **`fun` params**: `fun a => a + 1` with `a` unused → suggest `_a`.
- **`have`/`let` in `by` blocks** (the `have`/`let` node inside `by`):
  `have h : Nat := 1` with `h` never referenced before the proof ends →
  F841. This is the highest-value port: proof scripts accumulate dead
  `have`s constantly. Must exempt the last `have` feeding an implicit
  term-position use, and skip hypotheses named `_`, `this`, `h✝`
  (inaccessible).
- **`let` in term mode**: same treatment.
Caveat: shadowing in nested binders must be position-aware, like the
existing reference-position machinery (`refs` are byte-anchored already).

### F842 — unused-annotation
Lean analogue: binder type ascriptions that serve no documentation purpose
are rare; closest is an unused `variable` command (`variable` node)
declared in a file but never used by any decl. Portable as a file-level
check on `variable` names vs. reference set.

### F702/F706 — `assert`/`exit`-class constructs
Python: `assert False`, bare `except: exit()`.
Lean analogue: **`sorry` / `admit` / `native_decide`** in committed code.
The grammar has dedicated `sorry` nodes (verified: `example : Nat := sorry`
parses as a `sorry` node), and `by_cases`-style escapes are identifiable.
Proposed codes: `F-sorry` (or reuse ruff's `B011` spirit: "assert False").
This is arguably the single most useful Lean lint, and it is trivially
detectable with the current grammar. **Recommended next implementation.**

### E402 — import-not-at-top
Python: module-level import after code.
Lean analogue: verified above — a late `import Foo` after a `def` gets
*absorbed into the previous declaration's `app` node* by the grammar
(`app 15..27 "1\nimport Foo"`), i.e. it silently changes semantics
(`import Foo` becomes applying `1` to identifier `Foo`!). Two possible
lints:
- Detect an `identifier` named `import` inside an `app` node →
  `E402 "import after declarations (parsed as an application)"` — this
  is a *correctness* lint, not style: the user almost certainly wrote
  valid-looking Lean that means something entirely different.
- Belt-and-braces: same detection feeds the fixer's sweep guard
  (`sweeps_top_level_command`), which already refuses to delete such
  regions.
**Recommended next implementation — cheap and catches real corruption.**

### E711/E712 — comparison to singleton
Python: `x == None` → `x is None`.
Lean analogue: `= true` / `= false` / `≠ true` where the type is `Prop`
— stylistically `by simp` / `decide` territory. Weak signal without type
info; the syntactic form `x = true` on `Bool` is legitimate Lean. **Skip**
(semantic rule in disguise).

### E722 — bare-except
Lean analogue: `exact?` / `aesop` / `omega` "catch-all" closers are fine;
the true analogue is `simp_all` / `tauto` as proof crutches, which is a
team-policy lint, not a correctness one. Skip (LeanLint-style policy lint).

### F601/F632 — `is`-vs-`==`, deprecated comparison
No analogue: Lean's `=` on `Prop` is the intended comparison. N/A.

### F701/F703 — statement separators
Python: multiple statements on one line.
Lean analogue: `;` between tactics (`by simp; exact h`) is *idiomatic and
common*. N/A by design — do not port.

### F501–F502 (percent-format, f-string-missing-placeholders)
Python: format-string typos.
Lean analogue: `s!"text"` (interpolated_str node) with no `{...}` hole —
verified parseable (`interp-plain` case). Marginal value: s-strings
without holes are legal and sometimes deliberate. `F502`-style check
(unbalanced `{` in interpolated strings) is portable but low value. Park.

### B006/B011/B015/B018-class bugbear rules
- `B018` "useless expression": statement-position terms whose value is
  discarded. Lean analogue: `#eval`-free bare term commands — the grammar
  distinguishes command vs declaration nodes, so a bare `expr_command`-ish
  node with no side-effect prefix (`#check`, `#eval`) could be flagged.
  The vendored grammar's command nodes (`check`, `eval`, `assert_cmd`,
  `print`, `reduce`) make side-effect prefixes explicit. Portable, medium
  value.
- `B015`/`B011`: no Lean analogue worth porting.

### UP-class (pyupgrade)
Python 2→3 idioms have no Lean analogue, but the *spirit* — modernize
outdated forms — maps to a small, high-confidence set:
- `theorem ... := by exact e` → `theorem ... := e` (a `by` block whose
  only tactic is `exact`): verified the `by` node's tactic sequence is
  inspectable. Safe autofix candidate.
- `have h : T := x; exact h` → `show`-elision: too semantic; skip.
- `def f := fun x => e` → `def f (x) := e` (pointfree-adjacent
  eta-expansion): mechanical and parseable but changes binder docs;
  opt-in only.

### RUF-class
- `RUF001/2/3` (ambiguous unicode): **directly portable and very
  relevant to Lean** — Lean identifiers legitimately contain `→`, `∀`,
  `ℝ`, but a `def` vs a Cyrillic `dеf`-lookalike or `--` vs `—` inside
  code is a real bug class. Check non-identifier-position characters
  against a confusables list. Recommended for the tool's unicode-heavy
  domain.
- `RUF010` (explicit conversion in f-string): N/A.

## Explicitly NOT portable (elaborator territory)

These need Lean's elaborator (types, implicit resolution, unification)
and belong in a Lean-side linter in the Mathlib/LeanLint tradition
(`register_option linter.…` + `addLinter`), not in a syntax-only tool:

- F821 undefined-name / F823 local-shadowing (name resolution is
  elaborator work; `open` makes any syntactic guess wrong)
- F402 import-shadowed-by-loop-var (no direct analogue; shadowing
  analysis needs scoping semantics beyond namespaces)
- E711/E712 comparisons (need `Prop`/`Bool` type info)
- anything touching implicit args, typeclasses, or coercions

## Priority order for lean4lint

1. **F-sorry** — `sorry`/`admit` detection. Trivial with the `sorry`
   node; zero false positives; enormous practical value.
2. **E402-lean** — `import` absorbed into an `app` (late import). Cheap,
   catches silent semantic corruption the sweep guard only partially
   covers.
3. **F841-lean** — unused `have`/`let`/binder names. Byte-anchored
   reference machinery already exists; needs careful inaccessible-name
   handling.
4. **RUF-confusables** — unicode confusables outside identifier
   positions.
5. **UP-exact-by** — `by exact` → term-mode. Autofixable.

Each new rule should land with: a unit test in `src/lint.rs`'s test
module, a CLI test in `tests/cli.rs`, and a row in the README
diagnostics table — same as the existing U/F/E/W rules.
