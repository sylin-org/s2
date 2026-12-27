# @sylin-org/s2

Install with `npm install -g @sylin-org/s2` and run `s2 help`.
Node 18+ and x64 Windows, Linux (including musl), or FreeBSD are required.

The installer downloads the native executable from the matching
[GitHub release](https://github.com/sylin-org/s2/releases) and verifies its
SHA-256 against the pins shipped in this package before installation.
Set `S2_SKIP_DOWNLOAD=1` to defer the download until first use.
Installation does not start a service.
