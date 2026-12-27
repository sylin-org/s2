# `s2-spec`

Canonical resource catalog, ten vertical bounded contexts, LinqR authorization policies, and typed domain records for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## What this crate owns

- **Canonical `Catalog`:** Single source of truth for S²'s 166 canonical resources and 10 non-overlapping monikers (`hostname`, `card`, `doctor`, `cpu`, `gpu`, `memory`, `socket`, `playback`, `recording`, `battery`), verified at compile time for uniqueness and ambiguity freedom.
- **Ten Bounded Contexts:** Typed record schemas for `host`, `compute`, `storage`, `network`, `process`, `service`, `device`, `power`, `media`, and `meta`.
- **Policy & Trust Model:** Caller rings (`Local`, `Mesh`, `Public`), authorization postures (`read_only`, `mesh_ops`, `operator`), and privacy-veiled field rules compiled into `linqr` permits.
- **Setup & Diagnostics Schemas:** Typed doctor findings, remediation previews, and workload suitability contracts.

## Usage

`s2-spec` is a runtime-free schema and policy crate (no Tokio, HTTP, or OS adapters). Most users install the `s2` CLI via [`sylin-s2`](https://crates.io/crates/sylin-s2) or `@sylin-org/s2`; embed `s2-spec` directly when authoring custom S² adapters or typed `linqr-wire` clients.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Resource Addressing Standard](https://github.com/sylin-org/s2/blob/main/docs/namespaces/STANDARD.md)
- [Resource Catalog Manifest](https://github.com/sylin-org/s2/blob/main/docs/namespaces/MANIFEST.md)
- License: Dual-licensed under MIT OR Apache-2.0
