# `s2-web`

HTTP REST API, Server-Sent Events (SSE) reactive streams, HTTP MCP transport (`POST /mcp`), and self-describing embedded Web Console for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## Endpoints & Transports

- **`GET /api/v1/s2?c=<command>`** — Execute read-only S² queries with caller-aware authorization.
- **`POST /api/v1/s2`** — Execute structured v2 `linqr-wire` resource queries (`{"resource":"system.service.inventory","wire_query":{...}}`).
- **`GET /api/v1/watch`** — Stream live reactive observations over Server-Sent Events (SSE) with automatic teardown on client disconnect.
- **`POST /mcp`** — HTTP Model Context Protocol transport sharing the exact same `s2-engine` dispatcher and authorization boundary as `s2 mcp`.
- **Embedded Web Console** — Zero-build-step interactive explorer served at `http://127.0.0.1:7722` via `s2 serve --read-only` or `s2 launch --read-only`.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Wire & Codec Reference](https://github.com/sylin-org/s2/blob/main/docs/CODEC.md)
- [Security & Privacy Boundaries](https://github.com/sylin-org/s2/blob/main/SECURITY.md)
- License: Dual-licensed under MIT OR Apache-2.0
