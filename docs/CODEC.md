# S² query codec and wire formats

The [shell parser](../crates/s2-engine/src/linq_parser/mod.rs) handles S²
commands, resource names and output options. The [shared codec](../crates/s2-engine/src/codec.rs)
maps query clauses to a LinqR `WireQuery`. A structured HTTP or MCP request
can supply that query directly. Both paths must pass the caller's permit.

## Fleet query transport

The workspace requires Rust 1.92 or newer. For [Koi 2.1 companion settings](HOWTO.md#koi-companion-settings), use `KOI_URL`, `KOI_DISABLED=1` and `KOI_TOKEN_FILE`. The daemon is optional.

For a verified peer, [S² fleet](../crates/s2-fleet/src/member.rs) sends a structured `VersionedWireQuery` to `POST /api/v1/s2` over a `KOI/2` member stream. The pure-Rust `koi-wire` client checks the target acknowledgement before sending HTTP. Local Koi handles mutual authentication. The receiver evaluates the query under its `mesh` permit. If the handshake fails, S² reports a transport failure without trying ambient HTTP.

## Caller-scoped discovery

The [registry](../crates/s2-engine/src/codec.rs) contains 41 entities.
`S2Engine::describe_tool_for_entity` resolves aliases and checks access
before producing a tool schema. Treat the count as registry coverage.
Discovery can omit entire sources and columns for the current caller.

The [shared MCP dispatcher](../crates/s2-engine/src/mcp.rs) serves `s2 mcp`
and `POST /mcp`. Both use the same domain metadata, read-only annotations
and permitted `wire_tool` schema. A LAN caller may receive a masked
`exe_path` in process results while a filter on that column is denied.
[Try the same three requests](HOWTO.md#discover-the-callers-schema-before-execution)
over either transport.

## Decoding and cache scope

`s2_codec()` initializes a `HotCodecCache` once with a capacity of 256 entries.
The builder registers entity schemas, command clauses and per-entity aliases.
For example, `pid` resolves to `id` for processes. S² opts into four
`CodecErgonomics` settings in LinqR at the [pinned revision](../Cargo.toml)
`63866c2`. The [shell helpers](../crates/s2-engine/src/linq_parser/shell_sugar.rs)
handle forms such as PowerShell comparisons and bare Boolean fields.
[Watch parsing](../crates/s2-engine/src/linq_parser/watch_parse.rs) separates
timing and output controls from the row query.

| Setting | Effect in the shell |
| --- | --- |
| `analytics` | Parse `groupby` or `group_by` and `aggregate`. `Codec::encode` can round-trip these clauses. |
| `merge_multiple_where` | Combine repeated `where` predicates with AND. |
| `case_insensitive_string_ops` | Use case-insensitive matching for supported string operations. |
| `normalize_enum_hyphens` | Accept hyphenated spellings for enum values with underscores. |

The shell decodes prepared tokens through
`scoped("s2-shell", current_policy_epoch()).decode_for(entity, &prepared)`.
Changing the policy epoch separates later decodes from earlier ones.
The cache holds syntax. Every execution still requires an authorized source
and a `Permit` compiled for that caller. The [ring guard](../SECURITY.md#query-access-and-discovery)
can allow a masked projection while denying a predicate on the same column.

## Queries and responses

`s2 processes groupby status aggregate count` summarizes each status.
To name the count `n`, send this v1 request to `POST /api/v1/s2`.

```json
{
  "version": 1,
  "domain": "processes",
  "wire_query": {
    "group_by": ["status"],
    "aggregate": {"n": {"op": "count"}}
  }
}
```

`per_group status orderby working_set_mb desc take 1` instead retains one
process row per status. The [fleet executor](../crates/s2-engine/src/fleet_exec.rs)
uses `federated::merge_responses` to combine peer answers and `strip_fields`
to remove helper fields. A global merge can combine counts, sums, minima and
maxima. It rejects `avg` and potentially truncated peer groups. See the
[fleet limits](HOWTO.md#merge-fleet-groups-before-ranking).

For a local `page` request, S² maps `WireResponse::Page` to the
`S2Response` variant tagged `"kind": "query_page"`. Read `rows`, `has_more`
and `next_cursor` directly from the response. There is one top-level `kind`.
The response also reports `domain`, `applied_wire_query` and `total_unfiltered`.
Use [the cursor recipe](HOWTO.md#continue-a-page) to fetch another page.

`MachineCard` exposes `caps` and `storage_buses` as `Vec<String>` columns.
The v1 JSON representation remains an array of strings for each field.
Clients can project those columns directly.

## Wire outputs (`as <format>` and `Accept:`)

Choose a format supported by the source through `as <format>` (CLI/Exec), `?as=<format>` / `format` (HTTP), or the `Accept:` header:

| Format | Clause / alias | MIME type | Notes |
|---|---|---|---|
| JSON | `as json` *(default)* | `application/json` | Default for humans and agents |
| NDJSON | `as ndjson` | `application/x-ndjson` | One JSON object per line for `jq` and pipes |
| CBOR | `as cbor` | `application/cbor` | RFC 8949 binary counterpart to JSON (no Base64) |
| CBOR Sequences | `as cbor-seq` | `application/cbor-seq` | RFC 8742 streaming binary frames (ESP8266/IoT friendly) |
| Protobuf v3 | `as protobuf` / `as pb` | `application/x-protobuf` | Schema-driven 1-based field tags, no `protoc` |
| Proto3 Schema | `as proto` | `text/x-protobuf` | Synthesized `syntax = "proto3";` from LinqR `Schema` |
| SSE | `as sse` | `text/event-stream` | Typed `snapshot`, `added`, `changed`, `removed`, `heartbeat`, and `done` events |
| Multipart Stream | `as multipart` / `as mjpeg` | `multipart/x-mixed-replace` | Raw screen frames with `X-S2-*` physics headers (no Base64) |
| Image | `as png` / `as jpeg` | `image/png`, `image/jpeg` | Direct display or console capture image bytes |
| Console Text | `as text/plain` / `as text/x-ansi` | `text/plain`, `text/x-ansi` | Plain UTF-8 or 16-color ANSI SGR virtual console dumps |
| Audio / Video | `as wav` / `as aac` / `as mp3` / `as mp4` | `audio/wav`, `audio/aac`, `audio/mpeg`, `video/mp4` | Pure-Rust WAV and fMP4 muxing with native OS or `ffmpeg` codecs |

### Wire format consumer contract

The [HTTP query handler](../crates/s2-web/src/routes/query.rs) uses
`WireFormat::write` for page and scalar answers and for query SSE.
For row results, the engine preserves the v1 framing. NDJSON sends one row
per line, CBOR sends one array, and CBOR sequences send one item per row.
[Inventory watches](../crates/s2-engine/src/watch/inventory.rs) apply each
subscriber's permit before emitting a projected change. The event key can
still identify a row when `select` omits the key column.

- Encode vs decode support: `linqr-codec` implements both encode and decode for CBOR (`decode_cbor_item`, `decode_cbor_value`). Protobuf v3 support is encode-only (`encode_protobuf_row`, `encode_protobuf_rows`, `schema_to_proto3`); generate a client decoder from `GET /api/v1/proto/{entity}` or `s2 describe <entity> as proto`.
- Positional field-tag stability: `encode_protobuf_row` and `schema_to_proto3` assign proto3 field numbers sequentially as `(idx + 1)` from `schema.columns`. Reordering or inserting fields in a `#[derive(Queryable)]` struct changes field numbers and breaks wire compatibility for pre-generated Protobuf clients.
- Batch and stream framing: non-streaming `as protobuf` wraps rows in `<Entity>Batch { repeated <Entity> rows = 1; }`, while streaming watch outputs use varint length-delimited frames (`encode_protobuf_delimited`). `as cbor` returns one CBOR array, while `as cbor-seq` emits concatenated self-delimiting CBOR items.

### CLI examples

```powershell
# Binary Protobuf v3 & CBOR straight from any LinqR query
s2 processes orderby working_set_mb desc take 10 as protobuf --out procs.pb
s2 services where status=up select id,status as cbor --out svcs.cbor

# Synthesize a valid proto3 schema directly from LinqR's #[derive(Queryable)] Schema
s2 describe processes as proto
s2 describe events as proto

# Display capture with hardware-first compression ladder
s2 get screen.capture --out capture.png                                # compression=auto (lossless PNG)
s2 get screen.capture/mon-2 width=256 compression=lossy --out mon2.jpg # OS native JPEG (e.g. windows/wic-jpeg)
s2 get screen.preview --out preview.png                                # compact 320px thumbnail alias

# Live zero-Base64 multipart screen stream with motion gate & Hz cadence
s2 watch screen.capture width=256 compression=lossy where motion gt 0.01 every 60hz as multipart/x-mixed-replace
```

### HTTP examples

```bash
# Live codec manifest + hot cache stats + display encoder ladder (also in Settings > Daemon & safety)
curl http://localhost:7722/api/v1/codec

# Live generated .proto3 contract for any registered S² entity
curl http://localhost:7722/api/v1/proto/processes
curl http://localhost:7722/api/v1/proto/events

# Binary Protobuf / CBOR over HTTP (via ?as= or Accept:)
curl -H "Accept: application/x-protobuf" "http://localhost:7722/api/v1/s2?c=processes%20take%205" --output procs.pb
curl "http://localhost:7722/api/v1/s2?c=processes%20take%205&as=cbor" --output procs.cbor

# Zero-JS live screen stream (works directly in <img src="...">, OBS, VLC, Home Assistant)
# http://localhost:7722/api/v1/s2?c=watch%20screen.capture%20width=256%20compression=lossy%20every%2060hz%20as%20multipart/x-mixed-replace
# Per-monitor stream:
# http://localhost:7722/api/v1/s2?c=watch%20screen.capture/mon-1%20width=320%20compression=lossy%20every%2030hz%20as%20multipart/x-mixed-replace
```

## Display compression ladder (`compression=`)

S² probes host image codecs and falls back to zero-dependency `#![forbid(unsafe_code)]` Rust when native encoders are unavailable:

| Setting | Strategy | Windows | Linux |
|---|---|---|---|
| `compression=auto` *(default)* | Lossless by default (OS PNG, then pure-Rust Sub+Deflate PNG) | `windows/wic-png` | `rust/deflate-png` |
| `compression=lossless` | Forced lossless PNG | `windows/wic-png` | `rust/deflate-png` |
| `compression=lossy` *(or `as jpeg`)* | OS SIMD JPEG, falling back to `rust/deflate-png` | `windows/wic-jpeg` | `cjpeg` / `ffmpeg` / `convert`, fallback `rust/deflate-png` |
| `compression=none` | Uncompressed stored-block PNG | `rust/raw-png` | `rust/raw-png` |

`DisplayCaptureHub` shares display capture and encoding across subscribers. It stops work when the last viewer disconnects. Each frame reports its encoder and image metrics through `X-S2-Encoder`, `X-S2-Motion`, `X-S2-Changed-Pct`, `X-S2-Luma`, and `X-S2-Dominant-Color` (multipart/HTTP) or `frame.encoder` (SSE/JSON).

### Display cadence

On Windows, DXGI Desktop Duplication supplies frames and
`ID3D11VideoContext::VideoProcessorBlt` scales them before readback.
Treat `every 60hz` as a requested cadence. Capture, encoding, transport and
the client's rendering time all affect the rate at which frames appear.
