# Copy-Paste Dispatch Prompts — S² Greenfield Ablation & LinqR Sync

## 1. Wave A Prompt (`GA-1` → `GA-2` → `GA-5`, stop at `Gate-A`)

```text
You are executing Wave A of the S² Greenfield Ablation & LinqR Sync epic in `e:\repo\github\sylin-org\s2`.

1. Read:
   - e:\repo\github\sylin-org\s2\docs\epics\s2-greenfield-ablation\README.md
   - e:\repo\github\sylin-org\s2\docs\epics\s2-greenfield-ablation\LEDGER.md
   - The GA-1, GA-2, and GA-5 sections of e:\repo\github\sylin-org\s2\docs\epics\s2-greenfield-ablation\WORK_PACKAGES.md
2. Execute `GA-1` -> `GA-2` -> `GA-5` sequentially (recording exact before/after physical line counts for every modified/deleted file).
3. Rules:
   - Claim each WP `IN_PROGRESS` in `LEDGER.md` before editing, and mark it `NEEDS_REVIEW` (never `DONE`) once verified.
   - Do NOT touch `../LinqR` (log any LinqR limitation in Ablation Friction Notes in `LEDGER.md`).
   - Goal for GA-1: ZERO `Permit::unrestricted()` and ZERO `/api/this` or `/api/exec` strings anywhere in `crates/` (including `s2-spec`), plus 32-entity `describe_tool_for_entity` parity.
   - Goal for GA-2: ONE shared `crates/s2-engine/src/mcp.rs` powering both stdio MCP (`s2-cli`) and HTTP MCP (`s2-web`), with net line deletion >= 400 lines and `--no-default-features` passing.
   - Goal for GA-5: Unified `linqr_codec::WireFormat::write` for typed `WireResponse` shapes in `s2-web`.
4. After `GA-5`, run:
   - `Select-String -Path crates\*\src\**\*.rs -Pattern "Permit::.*unrestricted|unrestricted\(\)|/api/this|/api/exec"` (must return 0 matches!)
   - `cargo test --workspace -- --test-threads=1`
   - `cargo check -p s2-engine --no-default-features`
   - `cargo clippy --workspace --all-targets --no-deps -- -D warnings`
   - `.\scripts\build-release.ps1 -Check`
5. Update `LEDGER.md` with exact Net LOC deltas and Session Handoff Log entries, then STOP at `Gate-A` for Coordinator review. Do NOT start Wave B.
```

---

## 2. Coordinator Gate Review Prompt

```text
You are the Coordinator for the S² Greenfield Ablation & LinqR Sync epic.
Read `docs/epics/s2-greenfield-ablation/{README,LEDGER,WORK_PACKAGES}.md`, audit all `NEEDS_REVIEW` packages against scope fidelity, net-LOC ablation quality, security/zero-idle invariants, and independent verification (`cargo test --workspace -- --test-threads=1`, `--no-default-features`, `--features history`, strict Clippy `-D warnings`, cross-OS check), then update `LEDGER.md` and unlock the next Wave.
```
