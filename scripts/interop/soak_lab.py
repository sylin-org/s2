"""Disposable three-host Debian test. See docs/epics/multi-target-viewers.md."""

import argparse
import hashlib
import ipaddress
import json
import secrets
import shlex
import subprocess as sp
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUN = "s2soak-" + secrets.token_hex(6)
BIN = "/opt/" + RUN
STATE = "/run/" + RUN
SSH = [
    "ssh",
    "-T",
    "-oBatchMode=yes",
    "-oConnectTimeout=8",
    "-oStrictHostKeyChecking=yes",
]
lock = threading.Lock()


def emit(**data):
    with lock:
        print(json.dumps(data), flush=True)


def run(host, cmd, payload=None, check=True):
    for attempt in range(12):
        result = sp.run(
            SSH + [host, cmd],
            input=payload,
            capture_output=True,
            timeout=40,
            check=False,
        )
        if (
            result.returncode == 255
            and b"Could not resolve hostname" in result.stderr
            and attempt < 11
        ):
            time.sleep(2)
            continue
        if check and result.returncode:
            raise RuntimeError(
                f"SSH on {host} failed ({result.returncode}): {result.stderr.decode(errors='replace')[:180]}"
            )
        return result.stdout.decode().strip()


def root(host, cmd, payload=None, check=True):
    return run(host, "sudo -n sh -ec " + shlex.quote(cmd), payload, check)


def install(host, path, name):
    data = path.read_bytes()
    remote = BIN + "/" + name
    digest = hashlib.sha256(data).hexdigest()
    root(
        host,
        f"umask 077; cat > {remote}; echo '{digest}  {remote}' | sha256sum -c -; chmod 755 {remote}",
        data,
    )


def send(proc, obj):
    proc.stdin.write(json.dumps(obj) + "\n")
    proc.stdin.flush()


def receive(proc):
    line = proc.stdout.readline()
    if not line:
        raise RuntimeError("isolated Koi process exited during setup")
    return json.loads(line)


def unit(name):
    return (
        f"systemd-run -q --collect --unit={RUN}-{name} -p RuntimeMaxSec=900 "
        "-p NoNewPrivileges=yes -p ProtectHome=yes -p ProtectSystem=strict "
        "-p LimitCORE=0 -p UMask=0077 "
    )


SEAT = r"""
set -eu
sid=$(loginctl show-seat seat0 -p ActiveSession --value)
test -n "$sid"
fields=$(loginctl show-session "$sid" -p User -p Active -p Remote -p Type -p Class -p LockedHint)
for attr in Active=yes Remote=no Type=wayland Class=user LockedHint=no; do
    echo "$fields" | grep -qx "$attr"
done
uid=$(echo "$fields" | sed -n 's/^User=//p')
test "$uid" -gt 0
set -- /run/user/"$uid"/wayland-[0-9]
test "$#" = 1 && test -S "$1" || exit 1
test "$(stat -c %u "$1")" = "$uid"
command -v grim >/dev/null
command -v wlr-randr >/dev/null
echo "$sid $uid $1 $(stat -c %i "$1")"
"""


def desktop(host):
    seat = root(host, SEAT)
    _, uid, display, _ = seat.split()
    assert int(uid) > 0 and display.startswith(f"/run/user/{uid}/wayland-")
    # Tie this consumer to one active login and compositor socket, even if
    # the controller loses SSH. A failed recheck also ends the guard unit.
    guard = (
        "while true; do current=$("
        + SEAT
        + '); test "$current" = '
        + shlex.quote(seat)
        + "; sleep 1; done"
    )
    root(
        host,
        unit("seat").replace("ProtectHome=yes", "ProtectHome=read-only")
        + "--expand-environment=no /bin/sh -ec "
        + shlex.quote(guard),
    )
    return (
        f"-p BindsTo={RUN}-seat.service -p After={RUN}-seat.service -p User={uid} "
        f"-p BindReadOnlyPaths={shlex.quote(display)}:{STATE}-app/wayland-0 "
        f"-E WAYLAND_DISPLAY=wayland-0 -E XDG_RUNTIME_DIR={STATE}-app "
        "-E XDG_SESSION_TYPE=wayland "
    )


def prepare(role, host, koi, native):
    fields = run(
        host,
        "uname -m; head -1 /etc/os-release; systemctl is-active s2 koi; "
        "systemctl show s2 koi -p MainPID --value; echo $SSH_CONNECTION",
    ).splitlines()
    fields = [line for line in fields if line]
    assert fields[0] == "x86_64" and "Debian GNU/Linux 13" in fields[1]
    assert fields[2:4] == ["active", "active"]
    local = fields[6].split()[2]
    if ":" in local:
        local = run(
            host,
            """dev=$(ip -4 route show default | awk 'NR==1 {print $5}'); ip -4 -o addr show dev "$dev" scope global | awk '{print $4}' | cut -d/ -f1""",
        )
    addr = ipaddress.ip_address(local)
    assert addr.is_private and addr.version == 4
    profile = {"name": role, "ip": str(addr)}
    if role == "frames":
        root(host, "! grep -q 'koi-v1-s2' /proc/net/unix || exit 1")
    root(host, f"mkdir -m 755 {BIN}; mkdir -m 700 {STATE}")
    install(host, koi, "koi")
    if role != "desk":
        home = STATE + "-app"
        profile["socket"] = home + "/app.sock"
        command = f"{profile['socket']} s2.protected.{role}.soak.internal 0"
        identity = "-p DynamicUser=yes "
        if role == "metrics" or native:
            if role == "frames":
                identity = desktop(host)
            install(host, ROOT / "dist/s2-linux-x86_64-musl", "app")
            command = "serve-protected " + command + " --read-only"
        else:
            install(
                host,
                ROOT
                / "target/x86_64-unknown-linux-musl/release/examples/protected_fixture",
                "app",
            )
        root(
            host,
            unit("app") + identity + f"-p RuntimeDirectory={RUN}-app "
            f"-p RuntimeDirectoryMode=0700 -E HOME={home} -E USERPROFILE={home} {BIN}/app {command}; "
            f"for i in $(seq 1 80); do if test -S {profile['socket']}; then stat -c %u {profile['socket']}; exit 0; fi; sleep .1; done; exit 1",
        )
        profile["uid"] = int(root(host, f"stat -c %u {profile['socket']}"))
        assert profile["uid"] > 0
    cmd = (
        unit("koi")
        + f"--pipe --wait -p WorkingDirectory={STATE} -p ReadWritePaths={STATE} {BIN}/koi"
    )
    proc = sp.Popen(
        SSH + [host, "sudo -n " + cmd], stdin=sp.PIPE, stdout=sp.PIPE, text=True
    )
    emit(role=role, prepared=True)
    return proc, profile, fields[4:6]


# The only policy write is on the disposable consumer, after checking the
# identity of the abstract local listener. No production endpoint is used.
POLICY = r"""
import socket,struct,http.client,sys
s=socket.socket(socket.AF_UNIX)
s.settimeout(5)
s.connect('\0koi-v1-s2')
pid,uid,gid=struct.unpack('3i',s.getsockopt(socket.SOL_SOCKET,socket.SO_PEERCRED,12))
assert pid==int(sys.argv[1]) and uid==0
body=b'{"policy":{"posture":"local_only","defaults":{"read":"local","stream":"local","write":"off","run":"off"},"overrides":{"system.display.capture":{"read":"mesh","stream":"mesh"}}}}'
s.sendall(b'PUT /api/v1/policy HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: '+str(len(body)).encode()+b'\r\n\r\n'+body)
resp=http.client.HTTPResponse(s)
resp.begin()
assert resp.status == 200, resp.status
resp.read()
s.close()
"""

MONITOR = r"""
import os,sys,json,time
from pathlib import Path
pids=dict(a.split('=') for a in sys.argv[1:])
for _ in range(420):
    now=time.monotonic()
    row={}
    active={line.split()[9] for line in Path('/proc/net/tcp').read_text().splitlines()[1:] if line.split()[3]=='01'}
    for label,pid in pids.items():
        p=Path('/proc')/pid
        if not p.exists(): sys.exit()
        stat=(p/'stat').read_text().split(') ')[1].split()
        fds=list((p/'fd').iterdir())
        established=0
        for fd in fds:
            try: link=os.readlink(fd)
            except FileNotFoundError: continue
            if link.startswith('socket:[') and link[8:-1] in active: established+=1
        row[label]=[sum(map(int,stat[11:15]))/os.sysconf('SC_CLK_TCK'),int(stat[21])*os.sysconf('SC_PAGE_SIZE')//1024,len(fds),int(stat[17]),established]
    print(json.dumps([now,row]),flush=True)
    time.sleep(2)
"""


def monitor(proc, role, start):
    for raw in proc.stdout:
        t, row = json.loads(raw)
        emit(role=role, at=round(time.monotonic() - start, 2), mono=t, samples=row)


def cleanup(host):
    root(
        host,
        f"systemctl stop {RUN}-app.service {RUN}-koi.service {RUN}-seat.service 2>/dev/null || :; "
        f"rm -f {BIN}/app {BIN}/koi {STATE}/clients.json {STATE}/viewer-0.json {STATE}/viewer-1.json {STATE}/target.json; "
        f"for dir in {BIN} {STATE}; do if test -d $dir; then rmdir $dir; fi; done",
    )


def main():
    if not __debug__:
        raise RuntimeError("Run with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ("desk", "metrics", "frames"):
        parser.add_argument("--" + role, required=True)
    parser.add_argument("--koi", required=True, type=Path)
    parser.add_argument(
        "--native",
        action="store_true",
        help="Use the active Wayland desktop on the frames host at 30 Hz",
    )
    parser.add_argument(
        "--cycles",
        type=int,
        default=0,
        help="Additional paired reconnects, six seconds on and six off",
    )
    parser.add_argument(
        "--seconds", type=int, default=300, choices=range(5, 601), metavar="5..600"
    )
    args = parser.parse_args()
    if args.cycles < 0 or args.seconds + 12 * args.cycles > 780:
        parser.error("total load must fit within 780 seconds")
    if args.cycles and not args.native:
        parser.error("--cycles requires --native")
    sustained = args.seconds >= 120 or args.cycles > 0
    hosts = {x: getattr(args, x) for x in ["desk", "metrics", "frames"]}
    assert len(set(hosts.values())) == 3
    for host in hosts.values():
        assert host.replace("-", "").isalnum() and not host.startswith("-")
        effective = sp.check_output(["ssh", "-G", host], text=True)
        assert "stricthostkeychecking true" in effective
        assert ".ssh/lab/" in effective.replace("\\", "/")
    records, monitors = {}, []
    emit(run=RUN, seconds=args.seconds, native=args.native, cycles=args.cycles)
    pool = ThreadPoolExecutor(max_workers=3)
    try:
        tasks = {
            r: pool.submit(prepare, r, h, args.koi, args.native)
            for r, h in hosts.items()
        }
        for r, task in tasks.items():
            records[r] = task.result()
        desk, init, _ = records["desk"]
        send(desk, init)
        invite = receive(desk)
        peers = ["metrics", "frames"]
        for role in peers:
            p, cfg, _ = records[role]
            send(p, dict(cfg, **invite))
        joins = [receive(records[r][0]) for r in peers]
        send(desk, joins)
        assert receive(desk)
        for r in peers:
            send(records[r][0], True)
        targets = {r: receive(records[r][0]) for r in peers}
        send(desk, [targets[r]["addr"] for r in peers])
        targets["desk"] = receive(desk)
        root(
            hosts["frames"],
            "python3 - " + str(targets["frames"]["pid"]),
            POLICY.encode(),
        )
        emit(ready=True)
        start = time.monotonic()
        for role, host in hosts.items():
            cmd = "sudo -n python3 -u - koi=" + str(targets[role]["pid"])
            if role != "desk":
                pid = int(run(host, f"systemctl show {RUN}-app -p MainPID --value"))
                cmd += " app=" + str(pid)
            p = sp.Popen(SSH + [host, cmd], stdin=sp.PIPE, stdout=sp.PIPE, text=True)
            p.stdin.write(MONITOR)
            p.stdin.close()
            monitors.append(p)
            threading.Thread(target=monitor, args=(p, role, start), daemon=True).start()
        time.sleep(20 if sustained else 3)
        emit(begin=round(time.monotonic() - start, 2))
        cmd = f"cd {STATE}; ulimit -c 0; python3 -u - {args.seconds} {int(args.native)} {args.cycles}"
        client = sp.Popen(
            SSH + [hosts["desk"], "sudo -n sh -ec " + shlex.quote(cmd)],
            stdin=sp.PIPE,
            stdout=sp.PIPE,
            text=True,
        )
        client.stdin.write(Path(__file__).with_name("soak_client.py").read_text())
        client.stdin.close()
        for line in client.stdout:
            emit(at=round(time.monotonic() - start, 2), client=json.loads(line))
        emit(end=round(time.monotonic() - start, 2))
        assert client.wait() == 0, "stream validation failed"
        time.sleep(32 if sustained else 5)
        for proc, _, _ in records.values():
            send(proc, True)
        for proc, _, _ in records.values():
            assert proc.wait(timeout=10) == 0
    finally:
        pool.shutdown(wait=True)
        for p in monitors:
            p.terminate()
        with ThreadPoolExecutor(max_workers=3) as cleaners:
            # Submit all removals even if one host goes offline.
            list(cleaners.map(cleanup, hosts.values()))
        for role, (p, _, original) in records.items():
            if p.poll() is None:
                p.terminate()
            state = run(
                hosts[role],
                "systemctl is-active s2 koi; systemctl show s2 koi -p MainPID --value",
            ).splitlines()
            assert [line for line in state if line] == ["active", "active"] + original
        emit(clean=True)


if __name__ == "__main__":
    main()
