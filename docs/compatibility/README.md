# Maintaining the compatibility page

The [public matrix](../COMPATIBILITY.md) records a dated observation for each environment. Use it during release acceptance. Keep the previous record until new evidence is available. Git history preserves replaced snapshots.

## Collect evidence privately

1. Verify the installed executable against the release manifest and check the actual service or scheduled task. Record OS version, CPU architecture, service manager and installation method independently of the S² card. Use the exact release tag and its source commit.
2. Inspect the active session. On Linux, cross-check session type, class and desktop with the running compositor or window manager. Distinguish a login screen from a signed-in session. Do not infer a compositor from a distribution or classify a virtual X server as the native session.
3. From a verified client run the read-only probe. It requires Python 3.11+ and the S² CLI. Set the expected size from your private roster, including the local member if present.

```sh
python -B scripts/compatibility_probe.py --expected 17
```

The probe issues machine card, hostname, dry-run rename, service, package, metric, display, playback and recording inventory checks. S² limits inventory queries to one row. The probe compares membership in memory and emits only outcome counts. It rejects duplicates, skips, a changing roster and mismatched totals. Compare with the intended roster privately since a count cannot detect a substituted member. Use `--target` with one verified member and `--expected 1` for individual results. Never paste a real selector or raw result into the ledger.

4. Check `s2 display.inventory --json` as the ordinary user in the relevant display environment. Compare with native output detection where possible. Repeat surprising empty results without a row limit. Keep display capture, audio streams, clipboard and console contents out of this pass.
5. For installation results, compare the pre- and post-install configuration and effective policy privately. Verify the executable of the active process. Require a changed boot ID and working service before marking a reboot pass. Require an actual OS version or build change and repeat those checks for OS upgrade credit. A plan cannot establish a successful mutation or restart.

## Record and review

- [environments.json](environments.json) holds public configurations. Assign the next numeric environment ID. An ID represents an OS and session combination, never a machine. Extend the reviewed vocabulary in [the generator](../../scripts/compatibility.py) when a new platform is verified.
- [validations.json](validations.json) pins releases to source commits and records the client version. Use one observation per configuration. Combine installations only when all recorded results agree. Separate differing outcomes. Use `peer` for a verified machine-service call, `local` for the client system and `previous` for prior evidence excluded from the current run.
- For a local build, record the base version in `release` and its full source commit in `candidate`. The page displays the candidate separately. Recheck every claimed result, including reboot and upgrade, before carrying it forward to a new build.
- Record the actual observation date. Use `untested` or omit a result when evidence is missing. An empty inventory, explicit denial and unavailable capability have distinct meanings. Label a failure only after checking the operation's expected behavior. See the [adapter playbook](../adapters/ADAPTER_PLAYBOOK.md).
- Never commit machine or account names, addresses, serials, environment dumps, screenshots, raw command output or private log links. The generator accepts a closed set of fields. Review any changes to the vocabulary and [page narrative](page.md.in) separately for privacy and freshness.

From the repository root, regenerate the page and [JSON Schema](schema.json), then run the same offline checks as CI.

```sh
python -B scripts/compatibility.py
python -B scripts/test_compatibility.py
python -B scripts/compatibility.py --check
```

Review the rendered tables and release links before committing the data, schema and page together. CI never contacts a lab system.
