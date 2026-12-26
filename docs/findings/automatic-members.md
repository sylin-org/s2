# Automatic S² calls between Certmesh members

**23 December 2026** · Koi `30f396d2` · S² working tree

## Using it

Start the normal elevated S² service on a joined machine running Koi. Keep the existing Koi integration enabled. Koi selects the route and proves both machine identities. The receiving S² service applies its own policy to every request. No viewer files, per-target ports or user-managed tokens are needed.

- From the command line, run `s2 lan/all metrics select id,current_value --json`. A read query targeting this machine uses the local engine. Remote card discovery can use authenticated member requests when the local multicast browser misses an announcement.
- In the **local** console, choose **Live via Koi** on a verified machine card. A direct link has the form `http://127.0.0.1:7722/?member=garden#live`. The Live view reads that peer through the local service. The surrounding console continues to describe the local machine.
- Check the receiving policy with `GET /api/v1/member/garden/policy` on the local console. The expected caller ring is `mesh`. For a stream, use `GET /api/v1/member/garden/s2?c=watch%20metrics%20every%20500ms`. The relay does not accept arbitrary destinations, forward browser credentials or follow redirects.
- Direct loopback with a loopback Host remains Local. Ordinary Koi HTTPS and unverified network callers remain Lan. A browser visiting the remote machine's ordinary HTTPS URL has no machine proof. Open the local console to use the member path.
- An administrator on the sending machine can use Koi directly. On Windows the SYSTEM pipe restricts writes. Standard Windows CLI users can request cards and structured metrics through the installed elevated S² service on port 7722. The client verifies the connected process, elevation and executable path. The service checks the pin again and reconstructs the typed request. This path does not forward arbitrary commands or broaden the Koi ACL.

## Boundaries

Unix uses root-owned runtime sockets. The S² member listener checks the peer UID before reading. On Windows S² checks the connected pipe's SYSTEM owner, session and server PID and executable. Koi maintains the membership proof and retires connections on withdrawal. S² accepts only the exact member preface for its current local DNS name and key ID. It rejects Local claims, forwarded identities, mismatched origins and wrong authorities. Ordinary HTTP never supplies a member verdict.

The transport authenticates a machine. Capability policy still determines what an authorized machine can do. Screen preview and capture remain Local by default. Only the previously approved Wayland desktop received Mesh read and stream permissions for those two capabilities. The helper runs with the active user's UID and GID and checks the unlocked local Wayland session.

## Verification

The lab contained 13 x86-64 Linux machines, one i686 Linux machine, one amd64 FreeBSD machine and one Windows workstation. The two-machine pilot verified Local, Mesh and Lan, with both directions returning native CPU metrics. The Koi operator independently checked all 15 member paths in each direction from Windows and a complete 16-host query from a Linux observer. A FreeBSD query succeeded with no local multicast cards. A single Windows-to-Wayland preview returned a valid PNG. Ordinary HTTPS to the same preview returned 403. No image was retained.

The standard Windows CLI returned 16 results with zero failures and zero skips after the Windows-only broker update. A later check timed out on the Wayland machine. Once it disappeared from discovery, the CLI returned 15 results from 15 queried machines with zero failures. Compare the queried set with the expected inventory when assessing coverage. A successful query alone cannot establish that every machine is online.

For the isolated test, run `scripts/test-koi-members.ps1 -KoiRoot <checkout> -Registry <offline-cache>` after building the Linux release. The disposable container uses real Koi membership, TLS and IPC with fixture discovery metadata. It checks the S² CLI, stream relay, caller classification and denied requests. The earlier [explicit viewer experiment](../epics/multi-target-viewers.md) is separate.

## Native capture and reconnects

Every test requested a 640-pixel-wide multipart preview at 30 Hz. The client checked frame boundaries, sizes and image signatures and discarded payloads in memory. Rates count delivered frames, including unchanged frames. They do not measure unique desktop updates.

| Run | Valid frames | Delivery | First frame | Largest gap |
| --- | ---: | ---: | ---: | ---: |
| Windows local CLI, 60.008 s | 1,799 | 29.98 fps | 109 ms | 39 ms |
| Wayland via the isolated Koi shared listener, 60 s | 417 | 6.94 fps | 300 ms | 196 ms |
| Wayland, first 45 paired reconnects | 1,820 | 6.63 fps | 227 ms median | 6.92 s |
| Installed Windows service, 60 reconnects | 3,623 | 30.07 fps | 72 ms median | 41 ms |

The Wayland test used an 800 × 480 source, the native wlroots helper and Rust deflate PNG at 640 × 384. The first minute reported motion on 415 frames. During steady capture the S² producer and waited children averaged 85.1% of one logical core. Target Koi averaged 9.7% and viewer Koi 7.2%. The producer's observed RSS peaked at 25.9 MiB and its late idle median was 10.1 MiB. All five monitored processes returned to baseline file descriptor and connection counts in each of 45 sampled idle windows. Measurements came from two-second samples. Short peaks can be missed.

Cycle 25 had a long stall. Cycle 46 returned HTTP 502 for video while metrics on a separate target continued. The desktop also went offline for SSH and regular HTTPS. Its boot history confirmed a restart. The cause was not established. The 60-cycle Wayland run was incomplete. Do not treat this as sustained 30 Hz support. Profile compositor readback, helper startup and PNG encoding independently before selecting a fix.

The installed Windows service opened three streams per cycle for roughly two seconds, disconnected them, then rested one second. All 180 connections succeeded over 197.2 seconds. The two remote Linux metrics feeds delivered 222 and 231 CPU records. Only 24 of the 3,623 local video frames reported motion. This exercises desktop delivery and concurrent member traffic on a quiet screen. It does not demonstrate 30 distinct frames per second on a moving desktop over the mesh.
