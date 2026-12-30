# OS adapter lessons

See [compatibility and validation](../COMPATIBILITY.md) for dated live results by release, desktop, compositor and caller.

A shared resource can have different native evidence on each OS. These notes record observed failure modes, the providers that handle them and useful regression cases. The observations describe tested configurations. Check availability on the target host with `s2 capability.inventory`.

## Per-OS adapter matrix

| Platform | Provider tree | Native evidence and recurring pitfalls |
| --- | --- | --- |
| [Windows lessons](windows.md) | [s2-adapter-windows](../../crates/s2-adapter-windows/src/) | DXGI and PDH memory accounting, SetupAPI, SCM dependencies, IP Helper, WASAPI, Media Foundation and service identities |
| [Linux lessons](linux.md) | [s2-adapter-linux](../../crates/s2-adapter-linux/src/) | procfs, sysfs, DRM, device mapper, Btrfs, init managers, compositor sessions, PipeWire and virtual terminals |
| [FreeBSD lessons](freebsd.md) | [s2-adapter-freebsd](../../crates/s2-adapter-freebsd/src/) | sysctl, ZFS ARC and pool deduplication, GEOM, rc.d, sockstat, OSS and terminal visibility |

## Ownership and scope

The [ten contexts](../namespaces/STANDARD.md) own types, shapes and policy defaults. Each OS implements [focused traits](../../crates/s2-engine/src/adapter/platform/) composed by [SystemAdapter](../../crates/s2-engine/src/adapter/platform.rs). The [engine](../../crates/s2-engine/src/context/) routes the request. [s2-media](../../crates/s2-media/src/) owns shared media processing. A missing provider returns an explicit boundary.

A provider capability handle identifies a native mechanism. A [Catalog address](../namespaces/MANIFEST.md) identifies the resource the caller requests. Keep those identifiers separate. A card can advertise broad support even if a particular session lacks permission to use it.

## Recording a lesson

Follow the [adapter playbook](ADAPTER_PLAYBOOK.md). Describe the OS quirk, the observed symptom, the adapter decision and the capability affected. Include the owning code and a regression test. Prefer a synthetic fixture that can run on every development OS. Do not include host identifiers, secrets or private captures.

The [contributing guide](../../CONTRIBUTING.md) lists the build and test gates. A cross-build verifies compilation. Record any live hardware checks separately.
