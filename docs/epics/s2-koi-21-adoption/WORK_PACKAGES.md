# S² — Koi `2.1` Adoption & Legacy Viewer Ablation — Work Packages

> Baseline: `E:\repo\github\sylin-org\s2` (`main` @ `ce2dc56`), targeting `koi-wire @ df9d75fb` (sharing `LinqR @ 63866c2`).

---

# WAVE 1 — Ablation & `koi-wire` SDK Adoption

---

## `WP-S1` — Ablate Retired `/v1/protected-routes` Viewers & `curl` Subprocess Layer

- **Wave / Tier:** W1 / Mid
- **Depends On:** —
- **Read First:**
  - `crates/s2-fleet/src/{lib.rs,koi.rs,viewer.rs}`
  - `crates/s2-web/src/{lib.rs,protected.rs}`
  - `crates/s2-cli/src/{args.rs,main.rs,serve_cli.rs,tests.rs}`

### Design Contract
1. **Remove retired `/v1/protected-routes` viewer subsystem (retired upstream in Koi `aa6dea3b`):**
   - Delete `crates/s2-fleet/src/viewer.rs` (811 LOC).
   - Delete `crates/s2-web/src/protected.rs` (254 LOC), `crates/s2-web/src/protected/tests.rs`, `crates/s2-web/examples/protected_fixture.rs`, and `scripts/test-koi-viewers.ps1`.
   - Remove `pub mod protected;` (and any `protected`-only helpers) from `crates/s2-web/src/lib.rs`.
   - Remove `CliAction::ServeProtected`, `serve-protected` parsing/help text, `run_protected`, and obsolete `protected_serve_has_no_tcp_fallback` test from `crates/s2-cli/src/{args.rs,main.rs,serve_cli.rs,tests.rs}`.
2. **Eliminate `curl`/`curl.exe` subprocess & temp CA file plumbing from `s2-fleet`:**
   - Remove `CachedWebRoot`, `write_private_temp_pem`, `split_curl_status_trailer`, `ensure_ca_pem_path`, `fetch_web_root_pem`, `KOI_CA_CACHE_TTL`, `CA_TEMP_COUNTER`, and the `curl`/`curl.exe` `Command` invocation from `crates/s2-fleet/src/{lib.rs,koi.rs}`.
   - Remove `viewer_get`, `viewer_status`, `viewer_inventory`, `viewer_member`, and `viewer_labels` (or keep any helper still needed by `member.rs` until `WP-S2`/`WP-S3` replace it — rename cleanly so no `viewer_*` ghost remains).
   - `KoiVerifiedTransport` now delegates directly to `member::post(...)` for both `post_exec_verified` and `post_wire_query_verified` with zero subprocess spawning and zero temp files on disk.
   - Remove `viewers` fields and viewer branches from `MdnsFleetProvider` in `crates/s2-fleet/src/lib.rs` (keeping `bounded_map` if still used, or removing if dead).
3. **Preserve strict security invariants:**
   - Verified Koi peers MUST still fail closed (never downgrade to ambient HTTP) when member transport is unavailable.
   - Zero `protected-routes`, `S2_KOI_VIEWER`, `serve-protected`, or `curl.exe` references left in `crates/`.

### Verification Commands
```powershell
cargo test -p s2-fleet -p s2-web -p s2-cli -- --test-threads=1
cargo clippy --workspace --all-targets --no-deps -- -D warnings
```

---

## `WP-S2` — Adopt `koi-wire @ df9d75fb`, Canonical `KOI_*` Env Contract & `GET /v1/peers/s2`

- **Wave / Tier:** W1 / Mid
- **Depends On:** `WP-S1`
- **Read First:**
  - `Cargo.toml`, `.cargo/config.toml.example`, `crates/s2-fleet/Cargo.toml`
  - `crates/s2-fleet/src/{koi.rs,lib.rs,advertise.rs}`
  - Read-only reference: `E:\repo\github\sylin-org\koi\crates\koi-wire\src\{lib.rs,client.rs,peers.rs,rows.rs}` and `E:\repo\github\sylin-org\koi\docs\spec\app-env-contract.md`

### Design Contract
1. **Workspace `koi-wire` pin & MSRV:**
   - Add `koi-wire = { git = "https://github.com/sylin-org/koi", rev = "df9d75fb" }` to `[workspace.dependencies]` in root `Cargo.toml` (default `client` feature ONLY — **do NOT enable `tls` or `jwt`** so zero C/CMake/`aws-lc-sys` deps enter S²!).
   - Bump `[workspace.package].rust-version` from `"1.91"` to `"1.92"` (matching `koi-wire`).
   - Add an optional `[patch."https://github.com/sylin-org/koi"]` block to `.cargo/config.toml.example`.
   - Confirm `Cargo.lock` resolves exactly ONE `linqr` / `linqr-wire` version (`63866c2`) and ZERO `aws-lc-sys` / `openssl-sys` / `rusqlite` in default builds.
2. **Canonical Koi `2.1` App Env Contract in `KoiBridge::from_env()`:**
   - Disable Koi probing when `KOI_DISABLED` is `1`/`true` (case-insensitive) **OR** legacy `S2_NO_KOI` is `1`/`true`.
   - URL resolution precedence: `KOI_URL` → `S2_KOI_URL` → `http://127.0.0.1:5641`.
   - Bearer token support: when `KOI_TOKEN_FILE` is set, read and trim the private file (rejecting symlinks/oversized files or world/group-readable permissions on Unix cleanly, failing closed or attaching only for loopback/configured Koi API URL) and pass it via `KoiClient::with_token(...)`. Never log token contents and never send the token to remote peers.
   - Add focused unit tests covering `KOI_DISABLED=1`, `KOI_URL` vs `S2_KOI_URL` precedence, and `KOI_TOKEN_FILE` bearer header delivery against a mock local server.
3. **Replace hand-rolled Koi DTOs & HTTP calls with `koi-wire`:**
   - Replace the hand-rolled Koi DTO structs in `crates/s2-fleet/src/koi.rs` (`KoiStatusResponse`, `KoiMachineRow`, `KoiOfferRow`, `KoiEvidenceRow`, `KoiMdnsRecordRow`, `KoiOfferSpec`, `KoiOffersPutRequest`, `KoiReadinessEvidenceRequest`, `KoiQueryRequest`, `KoiQueryResponse`, `KoiQueryCoverage`) with official `koi_wire` types (`DaemonStatus`, `MachineRow`, `OfferRow`, `EvidenceRow`, `MdnsRecordRow`, `OfferSpec`, `ReplaceOffersRequest`, `ReadinessReport`, `QueryRequest`, `Answer`, `Coverage`, `PeersResponse`, `MeshPeerRow`, `TrustState`, `ExposurePolicy`, `Lifetime`, `Locality`, `ReadinessMode`, `Source`).
   - Expose a clean `KoiBridge::client(&self) -> Option<koi_wire::KoiClient>` helper (configured with bounded timeouts + optional `KOI_TOKEN_FILE` bearer) so both async callers (`s2-cli`, `s2-web`) and sync `s2-fleet` callers share the exact same client configuration!
   - Use `KoiClient::mesh_peers("s2")` (`GET /v1/peers/s2`) in `KoiBridge::fetch_space_context` and peer resolution (with graceful fallback to the existing `machines` + `https-info` join if an older Koi 2.0 daemon returns 404 on `/v1/peers/s2`, so S² stays compatible with both Koi 2.0 and Koi 2.1!).
   - Use `KoiClient::report_readiness_batch` in `KoiRegistrar::report_health` / `post_endpoint_readiness` (sending web + mcp + doctor reports in one batched call instead of 3 sequential HTTP round-trips, falling back cleanly on 404 if needed!).
   - Keep `s2-engine --no-default-features` and `s2-spec` 100% free of `koi-wire`.

### Verification Commands
```powershell
cargo test --locked -p s2-fleet -- --test-threads=1
cargo test --locked -p s2-engine --no-default-features -- --test-threads=1
cargo tree -p s2-cli -e normal
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
```

---

## `WP-S3` — Adopt `koi_wire::member` & `KoiClient::watch_lifecycle` across `s2-fleet`, `s2-web` & `s2-cli`

- **Wave / Tier:** W1 / Mid
- **Depends On:** `WP-S2`
- **Read First:**
  - `crates/s2-fleet/src/member.rs`
  - `crates/s2-web/src/member.rs`
  - `crates/s2-cli/src/koi_lifecycle.rs`
  - Read-only reference: `E:\repo\github\sylin-org\koi\crates\koi-wire\src\{member.rs,member/ipc.rs,session.rs}`

### Design Contract
1. **Outbound `KOI/2` Member Client (`crates/s2-fleet/src/member.rs`):**
   - Replace hand-rolled `authority()` label normalization with `koi_wire::sanitize_dns_label` and `koi_wire::member::valid_name`.
   - Replace hand-rolled `handshake()` (`KOI/2 connect ...` + `READY` ACK check), `valid_key_id`, and Unix `/var/run/koi-mesh.sock` peer-cred open with `koi_wire::member::{connect_on, dial_member, dial_with, valid_key_id}`:
     - On Unix: use `koi_wire::member::dial_member(&fqdn, &pin)`.
     - On Windows: preserve `s2_adapter_windows::koi_pipe::open()` Win32 SID verification (via `koi_wire::member::dial_with(&fqdn, &pin, s2_adapter_windows::koi_pipe::open)`) AND preserve the standard-user `ERROR_ACCESS_DENIED (5)` fallback to `127.0.0.1:7722` for read-only card/metrics/workload/suggestion queries!
   - Resolve verified remote peers cleanly via `KoiClient::mesh_peers("s2")` (verifying `!peer.is_local && peer.member_callable && peer.trust_state == TrustState::Verified && valid_key_id(&peer.machine_key_id)`, with clean fallback if `/v1/peers/s2` returns 404).
2. **Inbound `KOI/2` Member Listener (`crates/s2-web/src/member.rs`):**
   - Add `koi-wire.workspace = true` to `crates/s2-web/Cargo.toml`.
   - Replace hand-rolled `id()`, `validate()`, `KOI/2 member` line reader, and `READY` ACK writer with `koi_wire::member::{accept_on, valid_key_id}`.
   - On Windows: replace the hand-rolled 4-worker `KOI/2 accept s2` replenishment loop with `koi_wire::member::MemberListener::bind_with("s2", s2_adapter_windows::koi_pipe::open)` (or cleanly wrap it with S²'s 64-connection semaphore and `serve(...)`).
   - On Unix: keep S²'s `.lock` stale-socket recovery & root-parent ancestor check, delegating per-connection `KOI/2 member` validation and `READY` ACK to `koi_wire::member::accept_on`.
   - Preserve all `TrustRing::Mesh` ingress classification, strict `Host`/`Origin`/forwarding-header rejection, and `handoff_binds_each_request` regression tests.
3. **Lifecycle SSE Worker (`crates/s2-cli/src/koi_lifecycle.rs`):**
   - Add `koi-wire.workspace = true` to `crates/s2-cli/Cargo.toml`.
   - Delete the hand-rolled raw `TcpStream` HTTP/1.0 SSE parser (`connect`, `line`, `ready`, `wait_for_stop` ~120 LOC) and drive reconnection directly from `koi_wire::KoiClient::watch_lifecycle()` (matching `DaemonLifecycle::Ready { instance_id }` and `DaemonLifecycle::Stopping`, handling 404 fallback for older daemons, bounded exponential backoff, and automatic `KOI_TOKEN_FILE` bearer auth!).
   - Keep `lifecycle_eof_restores_offers_before_heartbeat_and_stops_cleanly` (updating its mock response headers to standard HTTP/1.1 if needed for `hyper`!) and verify restart replay, crash recovery, and clean shutdown withdrawal.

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

## `Gate-S1` — Coordinator Wave 1 Audit
- **Owner:** Coordinator (High-tier model)
- **Depends On:** `WP-S1`..`WP-S3` all `NEEDS_REVIEW`
- **Checks:** LOC reduction scorecard, zero `protected-routes`/`S2_KOI_VIEWER`/`curl` remnants, single `LinqR @ 63866c2` in `Cargo.lock`, zero C deps in `s2-cli` tree, workspace tests + minimal engine + history + rule proofs + 3-OS Clippy + 3-OS release build (`scripts/build-release.ps1`). Unlocks Wave 2.

---

# WAVE 2 — Documentation & Release Sync

> **Blocked until `Gate-S1` is `DONE`.**

---

## `WP-S4` — Documentation & Release Verification Sync

- **Wave / Tier:** W2 / Small
- **Depends On:** `Gate-S1` (`BLOCKED`)
- **Read First:** `README.md`, `docs/QUICKSTART.md`, `docs/HOWTO.md`, `docs/CODEC.md`

### Deliverable
- Remove all retired `serve-protected`, `S2_KOI_VIEWER*`, and `curl` verified-HTTPS notes from `README.md` and `docs/`.
- Document the canonical Koi `2.1` environment variables (`KOI_URL`, `KOI_DISABLED`, `KOI_TOKEN_FILE`, with `S2_KOI_URL`/`S2_NO_KOI` compatibility), `koi-wire` zero-curl `KOI/2` member transport, and Rust `1.92` MSRV.
- Verify all relative Markdown links resolve, zero stale `serve-protected`/`S2_KOI_VIEWER` mentions remain in public docs, and prose stays direct and human.
- Do NOT modify production `.rs` files in `WP-S4`.

---

## `Gate-S2` — Coordinator Final Audit
- **Owner:** Coordinator (High-tier model)
- **Depends On:** `WP-S4` `NEEDS_REVIEW`
- **Checks:** Full locked workspace tests, 3-OS Clippy, 3-OS release build (`scripts/build-release.ps1`), link & doc audit. Ready to commit & push S².
