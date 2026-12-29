# @sylin-org/s2

**S² (Semantic Substrate)** is a single-binary CLI, embedded Web Console, and MCP server for inspecting and operating Windows, Linux, and FreeBSD machines. Run it once for a host pulse, keep a query open to watch live changes, or ask the same question across an entire fleet.

## Install

Requires Node.js 18+.

```sh
npm install -g @sylin-org/s2
s2 --version
s2
```

Or run on demand with `npx`:

```sh
npx @sylin-org/s2
npx @sylin-org/s2 doctor
npx @sylin-org/s2 mcp --read-only
```

## Everyday Commands

```sh
s2                                                        # Live host pulse
s2 doctor                                                 # Health findings and coverage gaps
s2 explain sshd                                           # Trace a service across sockets, processes, and Koi
s2 service.inventory where status=up take 5 select id,status
s2 process.inventory orderby working_set_mb desc take 5
s2 watch service.inventory take 3 within 10s              # Live reactive watch
```

Explore resources by schema or natural intent:

```sh
s2 describe                                               # Browse the canonical resource catalog
s2 ask "gpu vram"                                         # Discover matching resources by intent
s2 run service[sshd].restart --dry-run                    # Preview mutations before applying
```

## Fleet Queries & Koi Mesh Integration

S² works completely standalone, and integrates natively with [@sylin-org/koi](https://www.npmjs.com/package/@sylin-org/koi) 2.2 when present (`KOI_URL`, `KOI_TOKEN_FILE`, `KOI_DISABLED=1`):

```sh
s2 peer.inventory where trust=verified
s2 fleet/all doctor
s2 fleet/all host.card
s2 fleet/all suitable inference vram=12GiB ram=16GiB
```

## Web Console, HTTP API & MCP Server

- **Web Console:** `s2 launch --read-only` (or `s2 serve --read-only` at `http://127.0.0.1:7722`)
- **JSON scripting:** append `--json` to any command (`s2 host.card --json`)
- **MCP Server (stdio):** point any MCP-compatible AI client at S² in read-only mode:

```json
{
  "mcpServers": {
    "s2": {
      "command": "npx",
      "args": ["-y", "@sylin-org/s2", "mcp", "--read-only"]
    }
  }
}
```

## Supported Platforms

| OS | Architecture | Binary |
| --- | --- | --- |
| Windows | `x64` | `s2-windows-x86_64.exe` |
| Linux (glibc & musl) | `x64` | Static `s2-linux-x86_64-musl` |
| Linux | `ia32` | Static `s2-linux-i686-musl` in releases with an i686 checksum |
| FreeBSD | `x64` | `s2-freebsd-x86_64` |

## Downloads, Integrity & Offline Use

During `postinstall` (or on first launch if deferred), the launcher downloads the matching executable from [GitHub Releases](https://github.com/sylin-org/s2/releases), verifies its SHA-256 digest against the immutable `checksums.json` shipped inside this package, and stores it under `vendor/`.

- `S2_SKIP_DOWNLOAD=1` — defer binary download until first invocation
- Installation never starts a background service automatically (`s2 install --user --read-only` previews startup setup).

For hosts without Node.js, download the standalone binary from [GitHub Releases](https://github.com/sylin-org/s2/releases) or install via Cargo (`cargo install --locked sylin-s2`).

## Links

- [Documentation & Architecture](https://github.com/sylin-org/s2#readme)
- [Quickstart Guide](https://github.com/sylin-org/s2/blob/main/docs/QUICKSTART.md)
- [Query, Watch & Media Recipes](https://github.com/sylin-org/s2/blob/main/docs/HOWTO.md)
- [Resource Catalog Manifest](https://github.com/sylin-org/s2/blob/main/docs/namespaces/MANIFEST.md)
- [Security & Privacy Boundaries](https://github.com/sylin-org/s2/blob/main/SECURITY.md)
- License: Dual-licensed under MIT OR Apache-2.0

Read-only global installations use a per-user cache under sylin/s2/VERSION. Cached binaries are checked against the release SHA-256 pin.
