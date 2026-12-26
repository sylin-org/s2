# Copy-Paste Dispatch Prompts (Provider-Agnostic)

Use these templates to offload Work Packages to any cheaper model or external coding agent (Claude, GPT, Gemini, DeepSeek, Kimi, Qwen, Codex, etc.), and to invoke the Coordinator for Gate reviews.

---

## 1. Auto-Pick Worker Prompt (Any Repo: `s2` or `LinqR`)

Paste this into a fresh agent opened in either `e:\repo\github\sylin-org\s2` or `e:\repo\github\sylin-org\LinqR`:

```text
You are an implementation worker on the S² <-> LinqR Modernization Epic.

1. Read these files first:
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\README.md
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\LEDGER.md
2. Pick the highest-priority READY Work Package (WP-*) in LEDGER.md that matches your current repository (S² or LinqR). Do NOT start any BLOCKED WP.
3. Claim it immediately in LEDGER.md (READY -> IN_PROGRESS, write your model name and date).
4. Read ONLY your WP's section in e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\WORK_PACKAGES.md and the exact files listed under "Read First".
5. Implement strictly inside "Allowed to Edit / Create" and respect "Do NOT Touch" and all repository invariants. If you hit a missing general primitive in LinqR while working in S², do NOT hack around it or edit LinqR—log it in the Friction & Upstream Queue in LEDGER.md.
6. Run every Verification Command listed in your WP until all pass with zero warnings.
7. Update LEDGER.md: set status to NEEDS_REVIEW (never mark your own WP DONE), record exact verification counts, append any friction notes, and append an entry to Session Handoff Log. Then stop and report your concise handoff summary.
```

---

## 2. Targeted WP Worker Prompt (Parallel Dispatch)

Use this when running two or more cheaper agents in parallel on disjoint lanes (for example, Model A on `WP-0.1` and Model B on `WP-0.2`):

```text
You are assigned Work Package <WP-ID> of the S² <-> LinqR Modernization Epic.

1. Read:
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\README.md
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\LEDGER.md
   - The <WP-ID> section of e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\WORK_PACKAGES.md
2. Confirm <WP-ID> is READY (or CHANGES_REQUESTED) in LEDGER.md, then claim it as IN_PROGRESS with your model name and date.
3. Read ONLY the files listed under "Read First" for <WP-ID>.
4. Implement all deliverables and Required Tests strictly within "Allowed to Edit / Create". Respect "Do NOT Touch" and all repo invariants.
5. Run every Verification Command in <WP-ID> until 100% green.
6. Update LEDGER.md: transition <WP-ID> to NEEDS_REVIEW (never DONE), fill Verification Summary, log any cross-repo friction, and append a Session Handoff Log entry.
7. Return a concise handoff report: files touched, tests added, verification command outputs, and any friction notes.
```

---

## 3. Coordinator Evaluation & Gate Review Prompt

Paste this back to your stronger coordinator model once one or more WPs are marked `NEEDS_REVIEW`:

```text
You are the Coordinator for the S² <-> LinqR Modernization Epic.

1. Read:
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\README.md
   - e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\LEDGER.md
   - Relevant sections of e:\repo\github\sylin-org\s2\docs\epics\s2-linqr-modernization\WORK_PACKAGES.md
2. Audit every WP currently in NEEDS_REVIEW:
   - Inspect `git diff` / `git status` against Scope Fidelity and Do NOT Touch rules.
   - Audit Dogfooding Cleanliness (no S² leakage into LinqR; no re-invented LinqR glue in S²).
   - Audit Security/Privacy invariants (Permit/Veil, Host/ring checks, zero-leak tracing, no serde "kind" collision).
   - Run full verification commands independently (including `cargo test --workspace -- --test-threads=1`, strict Clippy `-D warnings`, `.\scripts\build-release.ps1 -Check` for S² gates, and LinqR's full workspace tests for Wave 3+).
3. For each reviewed WP:
   - Mark DONE in LEDGER.md if all 5 binary criteria pass, OR mark CHANGES_REQUESTED with exact actionable fix bullets in the Coordinator Evaluation Log.
4. Review any new Friction & Upstream Queue entries and refine upcoming Wave 3/4 WPs if needed.
5. If all dependencies of the active Gate are DONE, mark the Gate DONE, flip newly unblocked downstream WPs from BLOCKED -> READY, and update the "Current Frontier" section at the top of LEDGER.md.
```
