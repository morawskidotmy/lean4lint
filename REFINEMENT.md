# lean4lint refinement loop — 8 rounds

Focus: correctness on real-world Lean proofs (mathlib4 as ground truth).

## Round tracker

- [ ] Round 1: oracle review → implement top fixes → verify (cargo test + mathlib smoke) → commit
- [ ] Round 2: re-review (verify R1 fixes, hunt regressions) → implement → verify → commit
- [ ] Round 3: re-review → implement → verify → commit
- [ ] Round 4: re-review → implement → verify → commit
- [ ] Round 5: re-review → implement → verify → commit
- [ ] Round 6: re-review → implement → verify → commit
- [ ] Round 7: re-review → implement → verify → commit
- [ ] Round 8 (final): verify batch, accepted-risks list, ship/no-ship verdict → implement verdict conditions → final report

## Verification tooling (run every round)

- `cargo test` in /home/dj/lean4lint (14 tests: 7 unit + 7 CLI incl. mathlib smoke)
- `python3 /tmp/opencode/smoke.py` — mathlib Order/ aggregate by diagnostic code
- Grammar rebuild pending: `npx tree-sitter generate` in /home/dj/vendor-tree-sitter-lean
  (for the `@[...] alias X.y := ...` fix), then rebuild lean4lint

## Notes

- Round 1 oracle: launched (ses_dc90310dcffeq5FGHFojtU7XjL) — completed; its
  fixes were committed as 1c8d71d (decl_start_byte, overlap-safe edit
  application, external-import fixability, public-import guard).
- Committed checkpoint: 1c8d71d + ff25372 (both suites green: 10 unit + 12 CLI).
- Known pending: grammar rebuild for `@[...] alias X.y := ...` support
  (parser.c regen in /home/dj/vendor-tree-sitter-lean).
- MEMORY CONSTRAINT: previous run OOM-killed. Rules for this run:
  - build with `cargo build --release` only (no debug builds; incremental
    debug artifacts already in target/ are large — consider `cargo clean`
    of debug profile if memory pressure appears)
  - one cargo invocation at a time; never run cargo + mathlib smoke in
    parallel
  - smoke tests stream files one at a time; never read the whole Mathlib
    tree into one Python list
  - watch `free -h` between rounds; swap use >2G is a warning sign
