# Releasing S²

The [release workflow](../.github/workflows/release.yml) runs the full CI checks
on pushes to `main`. For a new version it uploads four executables and
`SHA256SUMS.txt`. The local release script builds the same set by default.

| Platform | Artifact |
|---|---|
| Windows x64 | `s2-windows-x86_64.exe` |
| Linux x64 (musl) | `s2-linux-x86_64-musl` |
| Linux i686 (musl) | `s2-linux-i686-musl` |
| FreeBSD x64 | `s2-freebsd-x86_64` |

Merge the version change through normal review. Do not create a tag manually.

### Registry setup

Before the first merge, create a GitHub Actions environment named `release` restricted to
the `main` branch. Protect `main` and release tags. Permit the release job to create
tags and GitHub Releases with its job-scoped `contents: write` grant. Only registry
jobs use the `release` environment. Pull requests never publish.

1. The [npm trusted publisher](https://docs.npmjs.com/trusted-publishers/) for
   `@sylin-org/s2` must allow publishing from `sylin-org/s2`, workflow
   `release.yml`, environment `release`. The job uses GitHub OIDC exclusively.
2. Grant the repository access to the organization's `CARGO_REGISTRY_TOKEN`
   with rights to publish the crates in [publish.py](publish.py), including
   new crate creation for the first release. To migrate to
   [crates.io trusted publishing](https://crates.io/docs/trusted-publishing),
   enroll each crate for the same repository, workflow and environment before
   removing this repository's access to the shared token.
3. Check the release summary and run a fresh installation after publication.
   If a registry job fails, rerun the failed job at the original commit. The
   workflow checks exact versions, skips existing packages and rejects a mismatched
   repository or a yanked crate. For a failure after GitHub created a release,
   rerun all jobs at the same current main commit to rediscover it. Investigate any
   inconsistent tag or incomplete draft before retrying. Never move a published tag.

### How versions work

Set `workspace.package.version` in `Cargo.toml` and refresh `Cargo.lock` before
merging. The release workflow accepts `X.Y.Z` and `X.Y.Z-rc.N`. A new version
creates a matching `v` tag and native GitHub Release at the checked commit.
Release candidates use a GitHub prerelease and npm's `next` channel. Stable
releases use `latest`. Unchanged versions on subsequent commits skip publication.

In the runner checkout, the npm job generates the package version and SHA-256
pins from the workspace version and published assets. It verifies each pin against
the release checksum file and GitHub's asset digests. The checked-in npm files are
a known-good standalone example. No per-release checksum commit is required.
The workflow installs and tests the same tarball it publishes with public access.
The independent Cargo job verifies all pending packages with a locked dry run,
publishes in dependency order and checks the registry again.

### First publication and installation

When a new workspace version merges to `main`, the workflow builds native
binaries, publishes the GitHub Release (`S²:Prelude v0.x.y` for `0.*` releases),
and publishes both `@sylin-org/s2` on npm and all nine crates on crates.io. The
[Cargo staging script](stage_cargo.py) exports only tracked source, READMEs, and
license files from the release commit into a fresh directory. It adds exact
sibling dependency requirements and preserves package names and the lockfile.
The workspace and registry both use `s2-node` for the package providing the
`s2` executable. Its first publication needs permission to create a crate.
Initial creation of nine crates includes four
610-second waits for the [registry rate limit](https://crates.io/docs/rate-limits)
and sparse-index confirmation between chained sibling crates. Allow at least an
hour of token lifetime after the dry run.

After publication choose one installation method.

```sh
npm install -g @sylin-org/s2
# or
cargo install --locked s2-node
s2 help
```

Cargo releases through 0.6.3 used `sylin-s2`. For a checkout, run
`cargo install --locked --path crates/s2-node`. The executable, CLI syntax
and service names stay the same.

### Local verification without publishing

Use a fresh directory under `.build/` with Python 3.12+ and stable Cargo.

```sh
python -B packaging/test_publish.py
node --test packaging/npm/test/launcher.test.js
python -B packaging/stage_cargo.py HEAD .build/s2-package-check
cargo publish --manifest-path .build/s2-package-check/Cargo.toml --workspace --locked --dry-run
```

## Windows signing

The Windows build defers its manifest and sends only `s2-windows-x86_64.exe`
to the [Sylin signing workflow](https://github.com/sylin-org/.github/tree/main/signing).
The isolated package job requires all four returned binaries, then computes
`SHA256SUMS.txt`. Registry retries reuse the existing release. Developer builds
still write checksums locally. Before cutover, `enforce: false` keeps production
unsigned. Dispatch `signing_proof` only on a preauthorized main commit to test
without publishing. Require signing on main pushes after the proof.
