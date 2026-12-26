# S² `0.2` Intent & Unattended Parity — Work Packages

> Baseline: `E:\repo\github\sylin-org\s2` (`main` @ `3f9d608`).

---

## `WP-S2-1` — Intent-First Operator CLI (`s2` Bare Pulse, Plain `s2 help`, Short Human Nouns)

- **Tier:** Mid
- **Read First:**
  - `crates/s2-cli/src/{args.rs,main.rs,render/mod.rs,render/discovery.rs}`
  - `crates/s2-engine/src/{linq_parser.rs,lib.rs}`
  - `crates/s2-spec/src/manifest.rs`

### Design Contract
1. **Bare `s2` = calm host pulse:** Running `s2` with no arguments (when `--help`/`-h` is not passed) runs the `this` host summary cleanly (instead of dumping grammar syntax or erroring). Keep `s2 help`, `s2 -h`, `s2 --help` showing the rewritten intent help.
2. **Rewrite `s2 help` around 4 plain operator intents:**
   - **Check This Machine:** `s2` (`this`), `s2 doctor`, `s2 explain <target>`, `s2 processes`, `s2 services`, `s2 memory`, `s2 storage`, `s2 sockets`, `s2 devices`, `s2 batteries`, `s2 thermals`, `s2 conditions`, `s2 packages`, `s2 updates`
   - **Check Your Fleet:** `s2 lan`, `s2 lan/all doctor`, `s2 lan/<host> <query>`
   - **Watch, Diff & History:** `s2 watch <query>`, `s2 diff <snapshot>`, `s2 history`
   - **Operate & Serve:** `s2 service <id> start|stop|restart [--dry-run]`, `s2 launch`, `s2 serve`, `s2 install`, `s2 logs`, `s2 setup`, `s2 mcp`
   - Remove internal jargon from top-level help (*"cold, zero hardware I/O"*, *"1-turn host triage card"*, *"Pull-out hardware & capability spec tag"*, *"archetypes"*, *"having subcol"*). Keep full grammar details concise and approachable.
3. **Human-first short top-level nouns:**
   - Ensure `batteries`, `thermals`, `conditions`, `packages`, `updates`, `diagnostics`, `suggestions` resolve cleanly at top level (supporting `where`/`orderby`/`select`/`take`/`count`/`--json` and `lan/all ...`) without forcing users to type `system.power.battery.inventory` or `system.condition.inventory`.
   - Keep every canonical `system.*` dot-path working identically for MCP/wire compatibility.
4. Add unit/CLI tests verifying bare `s2`, the new `s2 help` structure, and every short human noun alias (local + fleet parse + filter clauses).

### Verification Commands
```powershell
cargo test --locked -p s2-engine -p s2-cli -- --test-threads=1
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
```

---

## `WP-S2-2` — Cross-Layer `s2 explain` (Koi + OS Causal Fusion) & `http_client.rs` Ablation

- **Tier:** Mid
- **Depends On:** `WP-S2-1`
- **Read First:**
  - `crates/s2-engine/src/doctor_exec.rs`
  - `crates/s2-fleet/src/{http_client.rs,koi.rs,lib.rs}`
  - `crates/s2-cli/src/render/` (explain renderer)

### Design Contract
1. **Cross-layer `s2 explain <target>` (Network + OS in One Causal Chain):**
   - When Koi is reachable (via `KoiBridge`, strictly respecting `KOI_DISABLED=1` / offline graceful fallback), `s2 explain <name-or-url>` queries Koi's `GET /v1/explain/{target}` AND correlates any returned local upstream port/address or service name with local OS facts from `S2Engine`:
     - Listening sockets (`sockets` matching that port)
     - Matching OS services (`services` — e.g. stopped/crashed/disabled unit + exit status)
     - Owning processes (`processes`) and active host conditions (`conditions` — e.g. memory/disk pressure)
   - Render both layers cleanly in one ordered causal trace (Network/Koi layer → Local OS/Socket/Service/Process layer → clear plain-language diagnosis & next action) in both human output and `--json`!
   - When Koi is offline or disabled, `s2 explain <target>` still diagnoses the target purely from local OS facts with zero error noise.
   - Add unit tests with mock Koi `/v1/explain/{target}` + fixture OS adapter verifying fused diagnosis (e.g. Koi reports upstream `127.0.0.1:8080` connection refused + OS adapter shows `api.service` crashed/stopped → fused root cause clearly names the crashed service!).
2. **Ablate hand-rolled HTTP/1.1 parser in `crates/s2-fleet/src/http_client.rs` (1,115 LOC):**
   - Replace the manual raw-socket HTTP/1.1 request/response/chunked-encoding parser with `hyper` + `hyper-util` (already present in `s2-fleet` via `koi-wire`!), keeping pure Rust (zero C/TLS deps), exact `FleetFailureKind` error classification, strict body size caps, and bounded connect/read timeouts.
   - Record the before/after LOC of `crates/s2-fleet/src/http_client.rs` in `LEDGER.md`!

### Verification Commands
```powershell
cargo test --locked -p s2-engine -p s2-fleet -p s2-cli -- --test-threads=1
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
```

---

## `WP-S2-3` — Unattended Parity (`s2 install`/`uninstall`, Rotating `s2 logs`, `s2 history`) + Docs Sync

- **Tier:** Mid
- **Depends On:** `WP-S2-2`
- **Read First:**
  - `crates/s2-cli/src/{args.rs,main.rs,serve_cli.rs}`
  - `crates/s2-engine/src/history.rs`
  - `README.md`, `docs/{QUICKSTART,HOWTO,CODEC}.md`

### Design Contract
1. **Unattended Service Lifecycle (`s2 install` / `s2 uninstall`):**
   - Add `s2 install [--user|--machine] [--apply] [--read-only] [--posture <P>] [--port <P>]` and `s2 uninstall [--user|--machine] [--apply]`:
     - Default (without `--apply`): prints a clean, deterministic dry-run preview of the exact service definition & paths (Windows Scheduled Task, Linux `systemd` user/system unit, FreeBSD `rc.d` script), inheriting `KOI_URL` / `KOI_TOKEN_FILE` env hooks cleanly when present.
     - With `--apply`: installs/removes cleanly using safe platform commands (with clear privilege check for `--machine`).
   - Add unit tests covering preview generation for all 3 platforms (Windows, Linux, FreeBSD) and CLI argument parsing.
2. **Bounded Rotating Redacted Logs (`s2 serve` + `s2 logs [--tail <N>] [--follow] [--log-dir <DIR>]`):**
   - When `s2 serve` runs with a state/log directory (or `--log-dir <DIR>`, opt-out `--no-log-file`), write structured redacted NDJSON logs to `<dir>/s2.log` with automatic 5 MiB cap + 1 rotated `<dir>/s2.log.1` (private permissions on Unix, zero bearer/token secrets ever written).
   - Add `s2 logs [--tail <N>] [--follow]` using `linqr-fs` file signals to follow appended lines cleanly across rotation!
   - Add unit tests verifying size-cap rotation, secret redaction, and tail/follow reading.
3. **Unattended Anomaly History (`s2 history [--since <DUR>] [--domain <D>] [--db <PATH>]`):**
   - Wire a clean CLI front door `s2 history` (and `s2 serve --history <PATH>`):
     - When compiled with `--features history`, reads/records bounded SQLite snapshots/anomalies via `s2-engine`'s `linqr-sqlite` history module (`--since 24h`, `--domain`, `--json`).
     - When compiled with default features (SQLite-free!), `s2 history` explains clearly and concisely that history requires building with `--features history` (zero `rusqlite` pulled into default `s2-cli` or `s2-engine`!).
4. **Docs Sync:**
   - Refresh `README.md`, `docs/QUICKSTART.md`, `docs/HOWTO.md` around the new intent-first CLI (`s2`, `s2 help`, short nouns, cross-layer `s2 explain`, `s2 install`, `s2 logs`, `s2 history`). Verify zero broken relative Markdown links and direct, human prose.

### Verification Commands
```powershell
cargo test --locked --workspace -- --test-threads=1
cargo test --locked -p s2-engine --no-default-features -- --test-threads=1
cargo test --locked -p s2-engine --features history history -- --test-threads=1
cargo test --locked -p s2-engine --test verify_rules
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
cargo clippy --locked --target x86_64-unknown-linux-musl -p s2-cli -p s2-adapter-linux --no-deps -- -D warnings
cargo clippy --locked --target x86_64-unknown-freebsd -p s2-cli -p s2-adapter-freebsd --no-deps -- -D warnings
```

---

## `Gate-S2-1` — Coordinator Audit
- **Checks:** Bare `s2` & `s2 help` intent audit, short nouns, cross-layer `s2 explain` test, `http_client.rs` LOC reduction, `s2 install`/`logs`/`history` tests, zero C/SQLite deps in default `s2-cli`, full locked workspace + minimal engine + history + `verify_rules` + 3-OS strict Clippy + 3-OS release build.
