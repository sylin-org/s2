## Summary

- What changed and why:

## Verification

- [ ] `cargo test --workspace -- --test-threads=1` passed
- [ ] `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed with 0 warnings
- [ ] `#![forbid(unsafe_code)]` preserved outside isolated Win32 FFI seams in `s2-adapter-windows`
- [ ] All test fixtures and docs are sanitized (zero personal hostnames, usernames, paths, LAN IPs, serials, screenshots, or recordings)
- [ ] If adding/updating an OS sub-adapter or hardware quirk fix:
  - [ ] Added sanitized golden-fixture unit tests
  - [ ] Recorded lesson in `docs/adapters/<os>.md` and updated `docs/adapters/README.md`
