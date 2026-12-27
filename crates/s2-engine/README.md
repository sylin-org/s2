# `s2-engine`

Ingest-agnostic execution engine, catalog-driven query parser, cold discovery (`describe` / `ask` / `help`), reactive watch coordinator, optional SQLite history, and shared MCP dispatcher for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## Cargo Features

| Feature | Default | Description |
| --- | --- | --- |
| `media` | Yes | Enables [`s2-media`](https://crates.io/crates/s2-media) capture, mixing, ducking, and pre-roll pipelines |
| `fleet` | Yes | Enables fleet query planning and federated peer aggregation |
| `history` | No | Opt-in bounded SQLite observation archive via `linqr-sqlite` (zero SQLite deps when disabled) |

Build a minimal, media-free engine with `default-features = false`.

## What this crate owns

- **Catalog-Driven Parser:** Compiles Shell-Native LINQ queries, watch windows, and fleet queries into typed `linqr-wire` plans with corrective operator hints.
- **Caller-Aware Authorization:** Every query, watch, discovery call, and MCP tool invocation compiles a caller-ring `linqr` permit — zero unrestricted bypasses.
- **Shared Reactive Watches:** Coalesced OS samplers, bounded sliding windows, sustained alerts, and explicit cancellation on last unsubscribe.
- **Shared MCP Dispatcher:** Powers both stdio (`s2 mcp`) and HTTP (`POST /mcp`) with identical discovery (`s2_discover`) and execution (`s2_exec`) semantics.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Query & Watch Recipes](https://github.com/sylin-org/s2/blob/main/docs/HOWTO.md)
- [Wire & Codec Reference](https://github.com/sylin-org/s2/blob/main/docs/CODEC.md)
- License: Dual-licensed under MIT OR Apache-2.0
