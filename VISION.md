# Vision

## Thesis

S² turns live operating-system state into typed, queryable, policy-scoped records that humans, scripts, and AI agents inspect and control through one substrate across Windows, Linux, and FreeBSD.

Run one command for a point-in-time answer, watch the same query as a zero-idle stream, fan it out across a verified fleet, or replay recorded observations—without learning a different grammar for every tool, OS, or transport.

- **Honest evidence first:** Distinguish `absent`, `unavailable`, `partial`, and `measured` state. Never fabricate `0` or `100% free` when a probe cannot read a sensor or counter.
- **One compiler across every surface:** CLI, `/api/v1/s2`, Web Console, and stdio/HTTP MCP all share one `s2-engine` built on [LinqR](https://github.com/sylin-org/LinqR).
- **Capability-scoped by construction:** Every caller enters through a 4-ring trust hierarchy (`off < local < mesh < lan`) enforced by LinqR `Permit`, `Guard`, and `Veil` rules—so denied columns vanish from discovery (`describe`, MCP `tools/list`, `wire_tool`) and cannot be probed through predicates.
- **Zero idle load:** No background polling loops, file watchers, or media pipelines run until a subscriber activates them, and they tear down when the last subscriber leaves.

## Prelude

**S²:Prelude** covers every release before `1.0.0` (starting with `v0.1.0`).

The CLI grammar, `/api/v1/s2`, the 2-tool MCP surface (`s2_discover`, `s2_exec`), and `s2-engine` are the working baseline. Keep everyday operator workflows steady while we exercise them across real workstations, servers, and fleets. When a concrete task exposes a problem with meaning, security, correctness, or cost, revisit the name, schema, or Rust API directly and remove the old path cleanly rather than carrying pre-1.0 compatibility baggage.

Pin a release tag or revision when embedding `s2-engine` or scripting against pre-1.0 builds.

### Graduating to `1.0.0`

Moving from **S²:Prelude** to `1.0.0` requires:

1. Freezing the canonical CLI grammar, `/api/v1/s2` wire envelopes, MCP tool contracts, and core `s2-spec` / `s2-engine` Rust APIs so downstream users can upgrade across `1.x` without breaking changes.
2. Publishing `LinqR` `1.0.0` (so `S²` depends on versioned crates rather than a pinned Git revision).
3. Completing the verified remote caller-trust contract across all supported fleet transports (see [docs/epics/koi-caller-trust.md](docs/epics/koi-caller-trust.md)).
4. Maintaining green automated CI and reproducible release builds across Windows, Linux musl, and FreeBSD.
