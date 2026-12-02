# lean4lint refinement loop — 8 rounds

Focus: correctness on real-world Lean proofs (mathlib4 as ground truth).

## Round tracker

- [x] Round 1: oracle review → implement top fixes → verify (cargo test + mathlib smoke) → commit
      (decl_start_byte, overlap-safe edits, external-import fixability)
- [x] Round 2: re-review → implement → verify → commit
      (error-region deletion guard, instance exemption, `end` word-boundary;
      oracle found 4 issues, all classes fixed; parse-error guard validated
      by probe)
- [ ] Round 3
- [ ] Round 4
- [ ] Round 5
- [ ] Round 6
- [ ] Round 7
- [ ] Round 8 (final): verify batch, accepted-risks list, ship/no-ship verdict

## Verification tooling (run every round)

- `cargo test --release` (14 unit + 15 CLI incl. mathlib smoke)
- `python3 /tmp/opencode/corpus_check.py` — mathlib Order/ aggregate by code
- Grammar regen pending: `npx tree-sitter generate` needs memory-capped run
  (default run balloons to 6 GB RSS); try `python3 /tmp/opencode/gen_capped.py`
  which caps RLIMIT_AS at 3 GiB — that run FAILED: allocation failed, so the
  cap is too tight. Try between 4-6 GiB next time.

## Notes

- MEMORY CONSTRAINT: previous run OOM-killed. Rules:
  - one cargo invocation at a time; never cargo + smoke in parallel
  - smoke tests stream; never read whole Mathlib tree into one list
  - watch `free -h` between rounds; swap use >2G is a warning sign
- Oracle R2 verdict: findings #1/#2/#5 implemented; #3 (named-section end
  matching over-pops namespace stack) and #4 (CRLF line_range) deferred
  to Round 3.
- Round 2 commit: 7732532 (on top of 1c8d71d, ff25372).
