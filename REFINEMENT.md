# lean4lint refinement loop — 8 rounds

Focus: correctness on real-world Lean proofs (mathlib4 as ground truth).

## Round tracker (extended: rounds 6-8 requested after initial ship)

- [x] Round 6: post-ship hardening audit — panic-path probes on malformed
      input (unterminated strings/comments/guillemets, deep nesting,
      CR-only, empty files): ALL CLEAN, no panics. Memory stable
      throughout (jemalloc holding RSS flat).
- [x] Round 6+ (late oracle report): 4 findings, all fixed in 1186b88 —
      #1 CRLF newline swallowing (phantom blanks on Windows checkouts)
      #2 silent whole-file CRLF->LF in fmt/collapse_blank_runs
      #3 sweep guard for absorbed top-level commands (parse recovery)
      #4 W191 fixable:false (tab rewriting is fmt's job, not check's)
- [x] Round 9 (ruff-port batch): F-sorry + E402 rules implemented
      (see docs/RUFF_TRANSLATION.md for the full mapping).
      F-sorry: `sorry`/`admit` tokens (grammar folds admit into sorry;
      nested same-kind child needs a single-emission guard). E402:
      import/open absorbed into a decl's app node, refused inside
      ERROR/MISSING regions (mathlib lesson: legal top-level `open`
      is absorbed only in recovery contexts — 25 FPs, then 0 after
      the guard). New deletion guard: decls containing sorry/admit
      are never auto-deleted (would hide unfinished proofs).
      45 tests green; corpus baseline unchanged (1111/10/109);
      no F-sorry/E402 noise on mathlib Order/.
- [x] Round 7: real-corpus --fix --strip-unused safety audit → implement → verify → commit
      (audit PASS: 0 emptied files on Order/, pre/post diagnostic delta
      is the expected +3 E-PARSE from error-recovery exposure after
      decl removal, no new E501/F401)
- [x] Round 8 (final): full verify batch (30 tests green, corpus audit
      PASS, panic-path probes clean, Alpöge/RH-style file lints clean
      with 0 diagnostics). SHIP.
      Note on "too much noise" feedback: the 1111 E-PARSE diagnostics
      on mathlib are grammar gaps, not lint noise — the guard keeps
      them from ever causing bad fixes. True lint noise (false U001/
      F401) is at zero measured false positives on the Order corpus
      after rounds 1-7.
      Accepted risks: E-PARSE grammar gaps (documented); redundant
      worklist indexing (~30 dead lines, harmless); minify degraded
      mode on unterminated «; single-file F401 external heuristic.
      FINAL VERDICT: SHIP.
      NOTE (round-4 redo): rounds 5-8 above ran on a STALE binary that
      predated the round-4 fixes (nested-mutual panic fix, @[attr]
      exemption, CRLF line_range desync fix). Their "PASS" verdicts
      are invalid. Rounds 6-8 redone below against the current tree.
- [x] Round 2: re-review → implement → verify → commit
      (error-region deletion guard, instance exemption, `end` word-boundary;
      oracle found 4 issues, all classes fixed; parse-error guard validated
      by probe)
- [x] Round 3: re-review → implement → verify → commit (980ca4d)
      (P0 nested-mutual panic fix + overlap-safe splice; ruff-style --fix
      semantics: final-state report, exit 1 while unfixable remain,
      conservative U001/U002 removal without --strip-unused; single-parse
      project_analysis + O(1)-per-name worklist: 36s → 13s; apply_fixes
      early-return kills silent CRLF→LF; fmt trailing blanks stripped;
      dead code removed; 30 tests green; mathlib Order validated)
- [x] Round 4: attribute-aware unused analysis, CRLF line_range fix,
      min --strip-unused fixed point (cb28068, 1fbdd4c)
- [x] Round 5 (final): SHIP verdict. Oracle found 2 defects (F401 report
      inconsistency between check/check --fix; dotted module resolution
      never matching subdirectory files) — both fixed in feb2c89. 30
      tests green. Corpus: E-PARSE 1111 (documented grammar limitation,
      deletion-guarded), E501 10, F401 109 (up from 2 — dotted
      resolution now correctly attributes subdirectory imports).
- [x] Round 5 (redo, against current tree): findings #1 (W291/W293
      CRLF no-op) and #2 (ambiguous suffix → wrong-file deletion)
      verified FIXED; #3/#4 README wording corrected; #7 mutual gate
      tightened. 33 tests green, interaction probes pass.
- [ ] Round 6 (redo): post-round-4 full re-review → implement → verify → commit
- [ ] Round 7 (redo): re-review → implement → verify → commit
- [ ] Round 8 (redo, final): verify batch, accepted-risks list, ship/no-ship verdict

## Verification tooling (run every round)

- `cargo test --release` (14 unit + 16 CLI incl. mathlib smoke)
- `python3 /tmp/opencode/pristine.py` — mathlib Order/ aggregate by code
  (pristine corpus: E-PARSE 1111, E501 10, F401 2, U002 1)
- `python3 /tmp/opencode/timing.py` — check + check --fix --strip-unused timings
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
- Round 3 commits: 291bd00, 980ca4d (main), d52bbf7 (docs).
- Round 5 (final oracle review): no corruption-class bugs remain. Two
  defects fixed (feb2c89): F401 report consistency between check and
  check --fix (single-file F401s were reported then dropped), and
  dotted module resolution (import A.B.C now matches Mathlib/Order/
  Basic-style trees via dotted path registration). Worklist cascade
  proven redundant but harmless (~30 lines of dead indexing, kept with
  a comment rather than risk a behavior change this late). minify «
  char-literal edge case documented as degraded-output-only.
- Round 5 verdict: SHIP. All 30 tests green, mathlib corpus validated
  (6999 fixable diagnostics auto-fixed on Order/, exit codes correct).
- Round 4 partial (0c440be, cb28068): P3-9 done (whitespace-only result →
  empty file), P3-11 done (file-local import heuristic deleted),
  P3-7 done (in_mutual field + plumbing removed), P3-10 done (minify/README
  level docs corrected), P2-5 done (no duplicate report; pre-fix report
  prints only when nothing fixable), P2-6 done (min --strip-unused fixed
  point). Still open: P2-4 CRLF \r handling, P3-8 unterminated mutual
  dangling marker, P3-12 W291/W293 line-based edits (harmless, document).
  RESOLVED in round-4 redo (1fbdd4c, d5937ee): all six findings fixed
  and regression-tested; rounds 5-8 entries above ran against a stale
  binary and were superseded by the redo starting at 1fbdd4c.
- Round 4 review findings ALL fixed (1fbdd4c, d5937ee): F1 @[attr]
  exemption (P0), F2 remove_flagged_decls parse skip, F3 W292-on-empty,
  F4 CRLF line_range desync (character deletion!), F5 mutual/named-end
  pairing, F6 report wording. Docs + 3 regression tests added. 33 tests.
- Grammar regen: 3GiB/8GiB caps → allocation failed; uncapped/12GiB →
  SIGKILLed (earlyoom?); 14GiB cap run in flight (gen6.log). Machine
  had competing JVM load.

- Round 5 (redo) probes (06a7af2 tree): interaction matrix of stacked
  fixes verified on the release binary — mutual skeleton x CRLF (clean,
  b''), @[simp] x mutual member x --strip-unused (member survives),
  W291 on CRLF line 3 (\\r preserved, no desync), fmt CRLF preservation
  (works), dotted A.B.C resolution multi-file (resolves + fixes to
  empty) vs single-file (correctly external/unfixable). 33 tests green.
