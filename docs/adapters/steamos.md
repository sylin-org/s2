# Installing machine services on SteamOS

Use the same Linux musl binaries as on other x86-64 distributions. No compiler, Node.js, pacman transaction or change to image protection is needed. Each application can be installed independently. Koi is needed for verified S² fleet access.

S² supports SteamOS machine installation from 0.6.4. Suzu 0.6.1 and Koi 2.3.3 predate this support. Check the binary digest and installation preview, especially when upgrading.

## Install

Use a regular desktop account with sudo access. Obtain the standard Linux artifacts from [Suzu](https://github.com/sylin-org/suzu/releases), [Koi](https://github.com/sylin-org/koi/releases) and [S²](https://github.com/sylin-org/s2/releases) once the corresponding releases include this support, or use verified candidates built on a development machine. Verify each download against its release manifest before extracting it. The examples assume the three executables are in the current directory.

```sh
uname -m
steamos-readonly status
findmnt --mountpoint /opt
df -h /opt /var
chmod +x ./suzu ./koi ./s2
./suzu install --dry-run --user "$(id -un)"
./koi install --machine
./s2 install --machine --bind 127.0.0.1:7722 --posture trusted_mesh
```

Check that protection is enabled and each plan names the path below. Stop if a plan points at the OS image or the offload is missing. Do not bind a private directory over a shared system path.

| Executable | System unit | State |
| --- | --- | --- |
| `/opt/suzu/bin/suzu` | `suzu@<user>.service` | `/var/lib/suzu/<user>/` |
| `/opt/koi/bin/koi` | `koi.service` | `/var/lib/koi/` |
| `/opt/s2/bin/s2` | `s2.service` | `/var/lib/s2/` |

### Storage for installs and upgrades

Use the persistent `/opt/<tool>` mount tree for each machine executable,
its replacement and any rollback copies. The installers stage replacements
beside the executable. When deploying a candidate manually, check the free
space on that filesystem **before** copying or stopping a service. Allow for
the candidate, a copy of the installed binary, atomic replacement and free
space for normal operation. Keep backups in a root-only directory such as
`/opt/s2/backup-<build-id>/` and verify the saved binary against the installed
one before switching. Leave service state and configuration in place.

On the tested image, `/var` was only 230 MiB. Three previous S² binaries
occupied about 130 MiB. Avoid `/var/backups` and `/var/tmp` for these large
files. If the executable offload is unavailable or full, stop the upgrade.

### Activate and verify

For a fresh installation with Suzu defaults and a loopback S² listener using the trusted mesh posture, run the following.

```sh
sudo ./suzu install --yes --user "$(id -un)" --use-default-config
sudo ./koi install --machine --apply
sudo ./s2 install --machine --bind 127.0.0.1:7722 --posture trusted_mesh --apply
```

For upgrades, back up configuration and review the existing units first. Use `./suzu install --user "$(id -un)"` interactively to keep existing preferences. Repeat the Koi and S² previews with the installation's original flags, including the S² posture, listener and read-only setting. Review any systemd overrides and administrator-owned token files separately. Apply only after comparing the definitions. Keep a single service per installation.

Koi admission is a separate trust decision. On a new host check `/opt/koi/bin/koi space status --json`. On the keeper, inspect `koi space eligible --json`, verify the intended peer and admit only that peer. Confirm the machine key on both sides with `koi space peers --json`. Public network classification can pause onboarding. Do not weaken the firewall to bypass that check.

## Verify and maintain

Open a fresh login shell for the new PATH. Non-login SSH sessions can use absolute paths. Repeat these checks after reboot and after an OS update.

```sh
systemctl is-enabled "suzu@$(id -un)" koi s2
systemctl is-active "suzu@$(id -un)" koi s2
bash -lc 'command -v suzu koi s2 && suzu doctor'
/opt/koi/bin/koi space status --json
curl -fsS http://127.0.0.1:7722/api/v1/policy
steamos-readonly status
```

From an authorized peer use `s2 fleet/<member> card --json` and `s2 fleet/<member> hostname --json`. Verify that the identity, device access and policy match the pre-upgrade checks. If startup fails, check `systemctl status opt.mount` and the unit journal before reinstalling.

Use each tool's own removal command. For S², preview with `/opt/s2/bin/s2 uninstall --machine`, then add `--apply` under sudo. This unregisters startup and removes the managed PATH and keep-list files. The executable and state remain. Preserve backups until recovery is verified.

## What survives an image change

On the tested SteamOS 3.9.10 image, `opt.mount` binds `/home/.steamos/offload/opt` to `/opt`. The image can appear writable in mount flags even while protected. Each installer checks the distinct executable mount and protected destination, then installs a root-owned executable. Each unit declares `RequiresMountsFor` so systemd orders startup after the mount. [systemd unit dependencies](https://www.freedesktop.org/software/systemd/man/258/systemd.unit.html)

SteamOS synchronizes state under `/var` and filters the writable `/etc` overlay during atomic updates. Inspect `/usr/lib/holo/holo-sync-var`, `/usr/lib/rauc/atomic-update-keep.conf` and the example in `/etc/atomic-update.conf.d/` on the target. The stock rules cover system units, enablement links, group files and custom keep lists. Each tool adds its own `/etc/atomic-update.conf.d/sylin-<tool>.conf` retaining its `/etc/profile.d/sylin-<tool>.sh`. Suzu also retains its udev rule. Koi retains its CA anchors, resolver drop-ins and the **entire** stock firewalld public zone file. Review local changes to that zone after an update. Custom zones need separate review.

The native installation, in-place reinstallation and reboot were tested. The update filter was checked with `sudo /usr/lib/holo/holo-sync-var --dry-run all` and a separate rsync dry run including symlinks. The stock report on this image lists some enablement links as discarded because it counts only regular files. Confirm the links and service state after an actual OS upgrade. A dry run cannot verify a future image's behavior.

## Packaging on other immutable systems

Valve recommends Flatpak for desktop software. A sandboxed graphical client could use the installed services over an authenticated interface. These daemons themselves need boot-time registration and host integration with USB permissions, DNS, trust stores or system management. Granting a desktop sandbox broad host control would undermine its isolation. [Valve desktop FAQ](https://help.steampowered.com/en/faqs/view/671a-4453-e8d2-323c) · [Flatpak sandbox permissions](https://docs.flatpak.org/en/latest/sandbox-permissions.html)

Choose persistence by the host's storage and update contracts. OSTree deployments share persistent `/var`. System extensions merge read-only content into `/usr` and `/opt` and still need separate writable state. Neither mechanism implies the SteamOS offload layout. Existing OSTree, NixOS and Guix installation paths remain independent. [OSTree and /var](https://ostreedev.github.io/ostree/var/) · [systemd-sysext](https://freedesktop.org/software/systemd/man/latest/systemd-sysext.html)
