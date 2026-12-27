# S² query and wire reference

The [shell parser](../crates/s2-engine/src/linq_parser/mod.rs) resolves scopes, verbs, resource names and output options. The [codec](../crates/s2-engine/src/codec.rs) translates query clauses into a typed LinqR `WireQuery`. HTTP and MCP clients can supply the query directly.

## Request contract

The HTTP resource endpoint is `/api/v1/s2`. The route is fixed. The structured body is a v2 [ResourceWireQuery](../crates/s2-spec/src/fleet_query.rs). Send `Content-Type: application/json` and choose exactly one request form.

**Command**

```json
{"cmd":"run service[Spooler].restart","dry_run":true}
```

**Resource query**

```json
{
  "version": 2,
  "resource": "system.service.inventory",
  "wire_query": {
    "filter": {"field":"status","op":"eq","value":"up"},
    "order_by": [{"field":"working_set_mb","dir":"desc"}],
    "select": ["id","working_set_mb"],
    "take": 5
  }
}
```

| Field | Contract |
| --- | --- |
| `version` | Optional. Defaults to 2. An unsupported version receives HTTP 426. |
| `resource` | Required canonical `system.*` address from the [manifest](namespaces/MANIFEST.md). Use a command for short spellings. |
| `wire_query` | Optional query object. An empty object requests the default read. |
| `point_key` | Optional single inventory ID, separate from the resource path. |
| `details` | Request extra evidence when available. Defaults to false. |

For example, `{"resource":"system.service.inventory","point_key":"Spooler"}` reads one service. Unknown envelope fields and mixed command/query requests fail. The HTTP handler also accepts an output preference (`as` or `format`). Keep command-only options such as `dry_run` out of the structured envelope.

Use `GET /api/v1/s2?c=...` for a URL-encoded read, preview or live watch. A live mutation over GET receives 405. For stream subscriptions use GET directly. [Route implementation](../crates/s2-web/src/routes/query.rs) · [Watch negotiation](../crates/s2-web/src/routes/watch.rs)

## Caller-scoped discovery

`GET /api/v1/codec` returns the caller's descriptor and cache statistics. Use `GET /api/v1/proto/system.service.inventory` for a generated proto3 schema. Discovery uses the Catalog. Where a caller can see only part of a row, the server withholds the full protobuf schema.

The [MCP dispatcher](../crates/s2-engine/src/mcp.rs) serves both stdio and HTTP. `tools/list` advertises permitted query resources in `s2_exec._meta["s2/resources"]`. Ask `s2_discover` for `mode="describe"` and a `resource`. The returned `wire_tool` describes which fields can be used in each clause. MCP accepts catalog monikers and resolves them before structured execution. See [assistant tools](HOWTO.md#assistant-tools).

A caller may be permitted to see a masked `exe_path` but forbidden to use it in a filter. Query construction, execution and discovery all depend on the caller. Never share a discovered tool schema between unrelated sessions.

## Decoding and cache scope

The [hot codec](../crates/s2-engine/src/codec.rs) registers typed schemas from the Catalog. LinqR handles grouping, aggregates, repeated `where` clauses, case-insensitive string operators and hyphenated enum spellings. Resource-specific aliases apply to fields. They do not add extra resource names.

The prepared-query cache is scoped by caller context and policy epoch. Reusing a decoded query does not confer a source grant. Each execution checks the source and applies the [current permit](../SECURITY.md#query-access-and-discovery).

## Queries and responses

`s2 process.inventory groupby status aggregate count` groups processes by status. A structured client can give the count a name.

```json
{"resource":"system.process.inventory","wire_query":{"group_by":["status"],"aggregate":{"n":{"op":"count"}}}}
```

The JSON response has one `kind` discriminator. A `query_result` carries `rows`, `domain`, `count` and query metadata. `domain` identifies the source in answers. Send `resource` in requests. A `query_page` also exposes `has_more` and `next_cursor`. Follow the [cursor recipe](HOWTO.md#continue-a-page) without changing the sort or filter. Machine card fields `caps` and `storage_buses` are arrays of strings.

## Fleet query transport

The [fleet executor](../crates/s2-engine/src/fleet_exec.rs) sends the same resource envelope over HTTP and Koi member IPC. The [member client](../crates/s2-fleet/src/member.rs) verifies the target acknowledgement before sending application data. A failed verified handshake stops the request. See [Koi settings](HOWTO.md#koi-companion-settings).

Global merges support count, sum, min and max. The executor refuses averages, distinct sets, cursor pages, per-group limits and potentially incomplete groups. It removes temporary sort fields before returning the result. Check [per-peer outcomes](HOWTO.md#fleet-queries) before using an aggregate.

## Wire outputs

Choose `as <format>` in a command, `?as=<format>` on GET or an HTTP `Accept` header. Support depends on the resource.

| Format | Command | MIME type | Contents |
| --- | --- | --- | --- |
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

For row results, NDJSON emits one row per line, CBOR emits an array and CBOR sequences emit one item per row. Pages and scalars retain their answer shape. A watch can identify a changed row even if `select` omits its key. [Inventory watches](../crates/s2-engine/src/watch/inventory.rs) apply the subscriber's grant before emitting changes.

Protobuf batches wrap repeated rows at field 1. Streams use varint length-delimited frames. Tags follow schema order, starting at 1. Regenerate client bindings after a field order change. Use a schema from the same release as the server.

```sh
s2 process.inventory take 5 as protobuf --out processes.pb
s2 service.inventory where status=up select id,status as cbor --out service.cbor
curl -G http://127.0.0.1:7722/api/v1/s2 --data-urlencode "c=process.inventory take 5" -H "Accept: application/cbor" --output process.cbor
```

## Display compression ladder (`compression=`)

The [media crate](../crates/s2-media/src/display/png.rs) can encode PNG in Rust when a native encoder is unavailable. Inspect the returned MIME type and encoder before choosing a decoder.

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
