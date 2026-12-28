# S² operator recipes

Start with the [quickstart](QUICKSTART.md). The media passes and pipeline inventory below require the [development build](../README.md#quick-start). Pick real IDs from your inventory. Quote bracketed IDs when a shell treats them as patterns. Commands that can change a machine include a preview unless the text explicitly describes applying a change.

[Hardware](#hardware-and-power) · [Services](#services-and-processes) · [Watches](#watch-a-typed-inventory) · [Media](#desktop-and-media) · [Fleet](#fleet-queries) · [HTTP](#http-requests) · [MCP](#assistant-tools) · [Startup](#automatic-startup-and-server-logs) · [History](#embedding-options-and-history)

## Hardware and power

```sh
s2 card
s2 cpu
s2 gpu.inventory
s2 memory.inventory where medium=vram
s2 storage.volume.inventory
s2 storage.drive.health
s2 device.inventory where bus.bottlenecked
s2 device.inventory having exports where domain=storage
```

Start with the card for capacity. Use the inventories to separate memory pools, mounted volumes and the hardware behind them. A volume and a physical drive are different units. Multiple mount points can share one pool. Check the [OS lessons](adapters/README.md) before summing them.

```sh
s2 battery.present
s2 battery.inventory --details
s2 thermal.readings
s2 diagnostics where category=storage
s2 power select source,battery.charge,external.online
s2 power.inhibitors
s2 power.history take 5
s2 power.readiness
s2 power.coverage select os,capability,state,backend
s2 condition.inventory where state=unknown select id,evidence
```

If battery evidence is missing, inspect `power.coverage`. A desktop might have no battery. A VM can also hide the source. Look at `power.readiness` and recent history before planning a workload. Never assume that a missing inhibitor proves a machine can sleep safely.

## Keep a machine available unattended

Run `s2 describe power.policy --json` to see the operations, elevation hints and commit modes. Inspect the active policy and preview the exact changes before writing. The preview does not create a checkpoint.

```sh
s2 power.policy
s2 set power.policy awake
s2 set power.policy awake --apply
s2 set power.policy restore
s2 set power.policy restore --apply
```

Use administrator privileges to apply or restore. The first successful apply keeps the prior values on that host. Reapplying preserves them. Restore verifies the original values before clearing the checkpoint. If a plan, session or managed setting changed independently, resolve the reported conflict first. Keep portable machines ventilated and on external power.

For an authenticated fleet, inspect everyone and start with one verified target. Replace `member` with its name.

```sh
s2 fleet/all power.policy --json
s2 fleet/all set power.policy awake --json
s2 fleet/member set power.policy awake --apply
s2 fleet/member set power.policy restore --apply
```

Use `fleet/all` for a reviewed fleet-wide change. Check each receipt and failure independently. Targets enforce their own policy, read-only mode and native privileges. No caller can change an ambient peer. The same commands work through the HTTP command endpoint and MCP `s2_exec`. A checkpoint belongs to one machine, with no distributed rollback.

Use `s2 power.policy --json` to inspect `value.entries.evidence`. Each component reports its scope, whether it was observed, warnings and blockers. An inactive account remains unknown. For GNOME the `.source` entries distinguish inherited defaults from explicit values. Restore resets inherited keys and verifies both the value and its source. Keep the same desktop session active through restoration. Even an already compliant policy can create a checkpoint on apply.

Windows manages AC and battery timers and the lid action on the active scheme. Linux uses a dedicated login-manager drop-in and checks active GNOME desktop and greeter timers separately. Declarative settings in an immutable store remain under the system administrator's control. FreeBSD uses ACPI lid and sleep-button settings plus a boot override, and refuses to overwrite an existing administrator override. Desktop agents outside the reported providers may still request sleep. Display blanking, locking, the power button and critical battery actions remain independent.

## Services and processes

```sh
s2 service.inventory where status=up and exposure=wildcard
s2 socket.inventory where state=listen orderby port
s2 process.inventory having socket.inventory where state=listen
s2 process.inventory without socket.inventory where state=listen
s2 explain Spooler
```

`having` retains processes with at least one matching socket. `without` keeps those with none. Each source needs its own grant. A missing PID on a socket can reflect OS visibility limits. Inspect the underlying socket evidence before inferring ownership.

```sh
s2 "service[Spooler].dependencies"
s2 service.inventory having dependencies where target=RpcSs
s2 run "service[Spooler].restart" --dry-run
s2 watch service.inventory where id=Spooler take 2 within 15s
```

Inspect the dry-run receipt for dependents, required privileges and native actions. On a machine you administer, remove `--dry-run` only after reviewing the expected interruption. Check the resulting state. A submitted request and a converged service state are separate observations.

### Group and rank

```sh
s2 process.inventory groupby status aggregate count
s2 process.inventory per_group status orderby working_set_mb desc take 1
s2 process.inventory orderby working_set_mb desc take 10 select id,name,working_set_mb --json
```

Grouping returns aggregate rows. `per_group` keeps original rows, here the largest process in each state. Use `--json` to preserve typed values and metadata in a script.

### Continue a page

```sh
s2 service.inventory orderby id take 1 page --json
```

Read `has_more` and `next_cursor`. When another page exists, store the returned cursor in a shell variable named `cursor` and pass it unchanged.

```sh
s2 service.inventory orderby id take 1 cursor "$cursor" --json
```

Keep the resource, filter, ordering and caller fixed. An empty cursor ends traversal. Requery for a fresh view if the host changes during inspection.

## Watch a typed inventory

```sh
s2 watch service.inventory select id,status take 5 within 30s
s2 watch package.inventory select name,version every 30s --changes-only within 5m
s2 watch capability.transitions take 3 within 15s
s2 watch events window 10m at_least 3 take 1 within 15m
s2 watch metric.inventory where current_value gt 80 for 10s within 1m
```

- An inventory starts from a baseline. `--changes-only` suppresses the initial rows. The engine reconciles identities before applying the event limit.
- An event window counts separate arrivals. A sustained predicate requires one key to remain matched for the requested time. A quiet source can therefore produce no output.
- `within` bounds the subscription. Ctrl+C cancels it. A shared source ends when its last subscriber leaves. A change hidden by the caller's projection or field mask produces no event.

For a dashboard, request SSE with `Accept: text/event-stream`. Use `curl -N` to avoid buffering.

```sh
curl -N -G http://127.0.0.1:7722/api/v1/s2 -H "Accept: text/event-stream" --data-urlencode "c=watch service.inventory take 5 within 30s"
```

## Desktop and media

Enumerate authorized sources first. Display capture, recording devices and clipboard contents can contain private material. Use a private output directory and remove captures when finished.

```sh
s2 display.inventory
s2 playback.inventory
s2 recording.inventory
s2 describe playback.volume
s2 set playback.volume 0.4 --dry-run
s2 clipboard.formats
s2 console.inventory
s2 describe display.virtual
```

A device list contains metadata. To request samples, specify a sample source. These examples write local files or render a short spectrum. A remote caller must have grants for every input.

```sh
s2 watch playback.spectrum bins=8 every 100ms take 10 within 5s
s2 watch playback.samples within 5s as wav --out sound.wav
s2 get display.preview as png --out preview.png
s2 watch display.capture width=640 every 10hz take 20 as mjpeg --out frames.mjpeg
s2 watch display.capture + playback.samples within 5s as mp4 --out clip.mp4
```

[The media crate](../crates/s2-media/src/) manages shared capture, DSP and muxing. Native backends and installed encoders determine the formats available. Requested cadence is a target. Inspect the [compression ladder](CODEC.md#display-compression-ladder-compression) and `s2 setup --check` if the requested output is unavailable.

Use `s2 get clipboard.content --out clipboard.bin` only after checking its MIME type. To preview setting an image, use `s2 set clipboard.content --in preview.png --dry-run`. Clipboard streaming defaults to off.

On a Linux virtual terminal, `s2 console.screen` reads the active VT and `s2 watch console.screen take 3 within 10s` follows changes. Permissions on the virtual console devices matter. A Windows session listing or a FreeBSD TTY listing does not establish that screen cells can be read.

### Mix and duck audio

Use `mix` to hear both tracks. To replace the soundtrack of a local video, add playback to the clip. Specify `override` to replace it with a microphone instead. These commands open live devices. Use a private output directory.

```sh
s2 watch playback.samples + recording.samples mix within 15s as wav --out conversation.wav
s2 watch clip.mkv + playback.samples within 15s as mp4 --out replacement.mp4
s2 watch clip.mkv + recording.samples override within 15s as mp4 --out narration.mp4
```

Adding a microphone to a clip without `override` keeps the original sound and mixes in the voiceover. To keep a clip's soundtrack alongside playback, add `mix` after `playback.samples`. Use `audio=off` on the clip to discard its audio explicitly.

For a cleaner playback recording, use the microphone as a volume control. The first command lowers playback by 14 dB once the microphone stays above −28 dBFS for 80 ms. It never adds the microphone samples to the WAV. The second responds to an active recording session even during silence.

```sh
s2 watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db within 30s as wav --out ducked.wav
s2 watch playback.samples duck by recording.active=true floor -12db within 30s as wav --out activity.wav
```

The sample trigger defaults to −28 dBFS for 80 ms. The default floor is −12 dB. Use `attack 10ms release 250ms` to set the two smoothing times explicitly. The OS trigger checks Windows capture sessions or Linux `pactl` sources every 250 ms without opening a microphone. If the host cannot report activity, including on FreeBSD, the command reports an unavailable observation.

### Keep the seconds before motion

```sh
s2 watch display.capture width=640 every 10hz preroll 5s when motion gt 0.15 postroll 3s within 60s as mp4 --out motion.mp4
s2 watch display.capture width=640 every 5hz gate by session.locked=false within 30s as mjpeg --out unlocked.mjpeg
```

The first command watches for one minute. When the normalized frame difference exceeds 0.15 it emits up to five seconds of earlier frames, the trigger and three seconds afterward. Further triggers extend the end. The default post-roll is two seconds. The buffer holds at most 180 frames and 128 MiB of RGB data. Higher resolutions or frame rates can shorten the retained interval. Without a trigger, a file can contain just the MP4 header.

The second command passes frames only while the OS reports an unlocked session. Unknown lock state stops the stream. Put the session gate before `preroll` to keep closed frames out of history. Every input, including a control, must allow the caller. The session lock signal and recording controls are Local by default.

### Inspect a running stream

Run `s2 serve --read-only` locally. In one terminal start a stream. From another, query the **same server** while it runs. A new CLI process has its own empty inventory.

```sh
curl -G http://127.0.0.1:7722/api/v1/s2 --data-urlencode "c=watch playback.samples duck by recording.active=true floor -12db within 30s as wav" -o playback.wav
curl -G http://127.0.0.1:7722/api/v1/s2 --data-urlencode "c=media.pipeline.inventory select id,sink_format,duck_gain_db,dropped_frames,subscriber_count"
```

Use `--data-urlencode` so the `+` in a mix reaches the server intact. See [pipeline inventory fields](namespaces/USAGE.md#active-media-pipelines) for the counters and access rules.

## Host setup and software

```sh
s2 setup --check
s2 setup --check --category privileges
s2 get hostname
s2 set hostname lab-node --dry-run
s2 package.manager.inventory
s2 package.inventory where name ~ ripgrep
s2 package.updates
s2 package.suggestion.inventory
s2 run package.install ripgrep --dry-run
s2 run update.apply scope=software --dry-run
```

### Optional package suggestions

A suggestion names a missing helper, the capability it could improve and the observed reason. Use `s2 package.suggestion.inventory --details` on the target host. Confirm the manager recognizes it and check whether the adapter marks the suggestion installable. If the list contains `preview-jpeg`, preview that specific ID.

```sh
s2 run package.suggestion.install preview-jpeg --dry-run
```

Suggestion installation requires both permission to read the suggestions and permission to install software. Recheck availability after any approved installation.

### When a media feature is missing

Start with `s2 setup media --check` and `s2 get recording.available`. A codec can enable transcoding even on a headless machine. It cannot provide a microphone, a playback monitor or access to another person's desktop.

On a supported Linux or FreeBSD host, preview just the optional encoder with `s2 setup media --enable media-codecs`. Check the package name, size and dependencies. On FreeBSD, `pkg install -n -U ffmpeg` shows the transaction against the local catalogue. With approval and the required privilege run `s2 setup media --enable media-codecs --apply --yes`. Run the check again and try the original operation. Repeating the selection with FFmpeg present skips installation. For declarative hosts, review the system configuration instead.

The selected operation supports `--json`. Generic setup JSON is inspection only. A negative or incomplete receipt has a nonzero exit status and sets the MCP tool error flag. Inspect its message even if the command produced structured output.

### Updates and delayed actions

An unknown pending software count is JSON null. Review the manager-specific detail and try `s2 package.updates` under the intended identity. The one-shot CLI stays open for native dispatch or update completion. To schedule cancellable work, use the managed service. Submit `run power.cancel` to that same service before dispatch and confirm the pending action has cleared with `get power`. An accepted schedule and a completed operation have different receipts.

Review the native package manager, selected package names and reboot implications. `setup --apply` is for selected, supported local changes. Follow the printed manual instructions for declarative systems. Use [the playbook](adapters/ADAPTER_PLAYBOOK.md) to report an adapter gap.

## Fleet queries

```sh
s2 peer.inventory select id,trust,caps,storage_buses
s2 peer.inventory where trust=verified
s2 fleet/all doctor
s2 fleet/all power.readiness
s2 fleet/all suitable build cores=4 ram=8GiB disk=20GiB
s2 fleet/all suitable inference vram=12GiB ram=16GiB duration=2h
```

`peer.inventory` examines the local roster. `fleet/all` requests an answer from each eligible host. Replace `all` with a returned ID to select a peer. A workload recommendation evaluates evidence and blockers. It does not schedule a job.

### Merge fleet groups before ranking

```sh
s2 fleet/all global memory.inventory where medium=dram orderby available_mb desc take 8
s2 fleet/all global process.inventory groupby name aggregate count orderby count desc take 10
```

Without `global`, ordering and limits apply separately on each peer. Global aggregation merges compatible groups before ranking. Count, sum, min and max can be merged. An average of local averages would weight hosts incorrectly. Unsupported requests and incomplete group inputs return errors. Check failures and capability skips alongside the merged rows.

## Koi companion settings

Set these variables in the process that runs `s2`. If S² runs as a service, configure its service environment. A shell export affects only programs launched from that shell.

| Variable | Behavior |
| --- | --- |
| `KOI_URL` | HTTP base URL of the Koi API, without `/v1`. Defaults to `http://127.0.0.1:5641`. Use a numeric loopback address for member calls and credentials. |
| `KOI_DISABLED=1` | Disables Koi probes, registration and member calls. S² can still discover LAN peers over mDNS. For one server invocation, use `s2 serve --no-koi`. |
| `KOI_TOKEN_FILE` | Path to a private file containing the local API bearer. Omit it for a daemon that accepts unauthenticated local requests. |

For Koi 2.2, keep the token file private and configure the account that runs the server. `--no-mdns` controls local advertisements independently. `s2 explain <target>` can add routing evidence from the local Koi API. If Koi is disabled or unreachable, local OS evidence is still useful.

Verified calls use the member route. The [fleet transport](../crates/s2-fleet/src/member.rs) checks identity and acknowledgement and reports a failed connection without downgrading it. An ordinary proxied HTTPS connection gets LAN permissions. See [caller classification](../SECURITY.md#trust-rings-and-caller-classification).

### Check a member route

Run `koi routes` locally. Current S² versions let Koi derive `s2` and `s2-mcp` from leased offers. Look for `source` equal to `offer:s2`. Both upstreams should match the S² process’s restricted loopback listener. The ordinary console port is never a substitute.

Older S² versions could leave an `operator` mapping for `s2`. Before upgrading, compare it with the installed process’s restricted socket and both S² offers. Record which mapping belongs to that installation. If it still points at the retired socket after upgrading, use `koi unmap s2` **only after confirming it was the old automatic registration**. The running service retries on its own. Preserve deliberate mappings and investigate any uncertain owner. See the [restart checks](findings/verified-fleet-routes.md#restart-check).

1. Inspect `s2 peer.inventory where trust=verified` and select the exact peer ID. Compare the card and the Koi roster before making a request.
2. Replace `lab-node` with that ID in `s2 fleet/lab-node doctor`. Inspect the per-host result even when the command completes successfully.
3. For an identity mismatch or missing acknowledgement, restore the intended registration and recheck the member key. For a policy denial, inspect the target permission and effective ring. Changing the connection to plain HTTP would lose verified identity.
4. On Windows a service can broker a limited set of reads if the local user cannot open the protected pipe. See the [Windows notes](adapters/windows.md).

## HTTP requests

Start `s2 serve --read-only` locally. Use the URL-encoded command form for reads, and a JSON body for a structured request.

```sh
curl -G http://127.0.0.1:7722/api/v1/s2 --data-urlencode "c=describe service.inventory"
curl http://127.0.0.1:7722/api/v1/codec
curl http://127.0.0.1:7722/api/v1/proto/system.service.inventory
curl -H 'Content-Type: application/json' -d '{"cmd":"doctor"}' http://127.0.0.1:7722/api/v1/s2
curl -H 'Content-Type: application/json' -d '{"resource":"system.service.inventory","wire_query":{"select":["id"],"take":5}}' http://127.0.0.1:7722/api/v1/s2
```

Choose `as cbor`, `as ndjson` or `as protobuf` for a supported query. Send binary output to a file. The [wire reference](CODEC.md) covers framing and errors.

## Assistant tools

For a local assistant, use a stdio server with `command` set to the executable path and `args` set to `["mcp","--read-only"]`. The HTTP transport accepts JSON-RPC at `POST /mcp`. Both use the same [dispatcher](../crates/s2-engine/src/mcp.rs).

After initialization, send each request separately. Use `tools/list` to inspect the read-only flag and `s2/resources`. Use `s2_discover` to obtain the allowed fields before building a query.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/list"}
```

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"s2_discover","arguments":{"mode":"describe","resource":"system.process.inventory"}}}
```

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"s2_exec","arguments":{"resource":"system.process.inventory","wire_query":{"select":["id","name"],"take":5}}}}
```

For a command, pass `{"cmd":"doctor"}` as the arguments to `s2_exec`. Check `result.isError` before reading tool content. Use CLI or HTTP streaming for a watch.

## Policy controls

Inspect `GET /api/v1/policy` from the local server. Change one canonical policy key at a time in the Web Console. Keep `--read-only` enabled for observation. A safety lock can be lifted by an authorized local operator. The startup read-only clamp cannot.

Set `S2_POLICY_HOT_RELOAD=1` before startup to follow file changes. A malformed replacement leaves the last valid policy active. Review [file permissions, defaults and source restrictions](../SECURITY.md) before granting other callers access.

## Automatic startup and server logs

Preview the user plan before applying it. The removal steps below are separate operations. Use them only when retiring the service.

The server defaults to loopback. Use `--bind IP:PORT` only after reviewing the
network posture and policy for remote clients. The startup plan carries `KOI_URL`,
`KOI_TOKEN_FILE` and `KOI_DISABLED` when set. Ensure the selected account
can read the token file. The plan never reads its contents.

```sh
s2 install --user --read-only --posture local_only --port 7722
s2 install --user --read-only --posture local_only --port 7722 --apply
s2 logs --tail 30 --follow
s2 uninstall --user
s2 uninstall --user --apply
```

| Platform | User scope (default) | Machine scope |
| --- | --- | --- |
| Windows | Scheduled Task at sign-in | SYSTEM task at startup |
| Linux with systemd | `~/.config/systemd/user/s2.service` under the user manager | `/etc/systemd/system/s2.service` |
| OpenRC | Use machine scope | `/etc/init.d/s2` in the default runlevel |
| runit | Use machine scope | `/etc/sv/s2/run` supervised through `/var/service/s2` |
| NixOS | User systemd manager | Generated `/etc/nixos/s2.nix` module |
| Guix System | Use machine scope | Declare the packaged Shepherd service as shown below |
| FreeBSD | `~/.local/etc/rc.d/s2` with a user crontab `@reboot` entry | `/usr/local/etc/rc.d/s2` with `s2_enable` |

Use `--machine` with an administrator-owned binary and configuration.
Run `s2 install --machine --check` from the verified release first. The preview
shows the executable the supervisor will start. JSON reports `executable` and
`stage_executable`. Linux and FreeBSD reuse a protected, root-owned executable.
For an upload in a writable directory, `--apply` copies the running image to
`/usr/local/libexec/s2/s2` by atomic replacement. The destination and its
parents must be root-owned, free of symlinks and closed to group and other
writes. On Windows place the release in an administrator-controlled directory
such as Program Files. A machine task rejects writable paths and reparse points.
Always verify the download before running it with privileges.

Applying machine changes requires Administrator or root. Use the same scope
to uninstall. Rerun the installer with the full set of desired options to update a
managed definition. Review and retire any independently managed definition first.
Removing startup leaves the binary, policy, logs and history in place.

For an existing single-seat wlroots installation, pass `S2_WLROOTS_USER=UID:GID`
explicitly to the Linux machine installer on each install or update. Both IDs
must be nonzero. This preserves the active, unlocked local seat checks and
does not export the user's runtime directory or session bus to the daemon.

On NixOS keep the verified binary at a persistent, root-owned path. Preview
`s2 install --machine`, then run it with `--apply` as root. Review the generated
module and include `./s2.nix` in the system's `imports` once. Activate the
configuration with `nixos-rebuild switch`. This lets NixOS manage the unit
across rebuilds. The optional `--open-firewall` adds a TCP rule for the chosen
port. Uninstall writes an empty module so the import still resolves. Switch
again to deactivate the service. No manual unit or Nix store edits are needed.

On Guix System use [the packaged Shepherd service](../packaging/guix/s2.scm).
Keep the module and verified static release at root-owned paths. For example,
with the module at `/etc/s2/s2.scm` and a matching 0.4.1 release, add these
forms before `operating-system` in the system configuration.

```scheme
(include "/etc/s2/s2.scm")
(define s2 (s2-package (local-file "/etc/s2/releases/0.4.1/s2") "0.4.1"))
```

Add `s2` to the system packages and `(s2-service s2)` to the services.
The default is read-only on loopback. On an enrolled Koi host, use
`(s2-service s2 #:posture "trusted_mesh")` for restricted peer access.
Run `guix system reconfigure /etc/config.scm` as root, then check
`herd status s2`. On upgrades, update the release path and version, reconfigure
and restart with `herd restart s2`. Remove both entries and reconfigure to
uninstall. Keep policy and logs outside the store.

`s2 serve` writes startup and HTTP status events to `~/.s2/s2.log` under
the interactive account. Linux and FreeBSD machine installs use `/var/log/s2`.
Explicit `--log-dir` takes priority over `S2_LOG_DIR` and `LOGS_DIRECTORY`.
State uses `S2_STATE_DIR` or `STATE_DIRECTORY` before the account directory.
Without a home, Unix state defaults to `/var/lib/s2` (`/var/db/s2` on FreeBSD)
and Windows uses `%ProgramData%\s2`. If the log file cannot be opened, the
server reports the problem and continues with stderr. Each line is JSON. Headers, URLs, query text and bodies
are excluded. The file rotates at 5 MiB and keeps one previous file,
`s2.log.1`. On Unix the logs are private to the owner. Pass `--no-log-file`
to disable file logging. To use another directory, pass `--log-dir DIR` to
both `s2 serve` and `s2 logs`. The reader shows the last 50 lines by default.
Use `--tail 0 --follow` for new events only. Press Ctrl+C to stop following.

For scripts, `s2 --version --json` reports the installed version. Add `--json`
to `install` or `uninstall` to inspect the plan before applying it. CLI parse
errors in JSON mode go to stderr with a nonzero exit status. `s2 logs --json`
returns an array. With `--follow` it emits one JSON record per line.

`s2 launch` accepts the same server flags as `s2 serve`, including
`--log-dir=DIR` and `--history=PATH` in history-enabled builds. If a server
is already running, a plain launch can reuse it. Requests for safety, storage,
foreground or discovery changes require a fresh launch. Check the default
loopback service with `s2 get substrate`. For another port, send `get substrate`
directly to that listener. With no explicit log directory, `s2 logs` also
looks for a machine log if the user log is absent. On Linux and FreeBSD, `BROWSER` takes
precedence over `xdg-open`. Use `--no-open` over SSH. For an IPv6 listener,
put brackets around the address, for example `s2 serve --bind [::1]:7722`.

## Embedding options and history

The [engine](../crates/s2-engine/Cargo.toml) enables `media` and `fleet` by default. A minimal embedder can turn both off. Construct `S2Engine::new` with an `Arc` holding a `SystemAdapter`. Use `for_caller` before discovery or execution when serving another principal. Keep synchronous probes off async worker threads.

SQLite is opt-in. Build the feature, start a recorder, then read its journal from another terminal.

```sh
cargo build --locked -p s2-cli --features history
./target/debug/s2 serve --read-only --history ./observations.db
./target/debug/s2 history --db ./observations.db --since 24h --json
./target/debug/s2 history --db ./observations.db --domain service.inventory
```

An explicitly enabled server records a snapshot at startup and every five minutes. The domain filter selects matching sources and anomaly keys. Omitting `--db` uses `~/.s2/history.db`. To record individual typed observations in that store, use the history-enabled binary with a writable local session.

```sh
s2 history record process.inventory
s2 history process.inventory orderby id select id,name
```

The [history store](../crates/s2-engine/src/history.rs) verifies its schema on open. The default journal retains up to 10,000 entries with transactional eviction. Repeated samples have distinct sequence keys. Reads apply the caller's live permit. Protect the database, sidecar files and backups as [sensitive observations](../SECURITY.md#query-traces-and-stored-observations).
