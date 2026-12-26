"""Offline KOI/2 integration. Only route inventory and card discovery are fixtures."""

import http.client
import json
import os
import socket
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

target, caller = sys.argv[1:]
fqdn = "s2.garden.lab.internal"


class Control(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        local = "garden" if self.server is garden else "desk"
        result = {}
        if self.path == "/v1/certmesh/https-info":
            result = {
                "active": True,
                "machine_name": local,
                "space_name": "Lab",
                "suffix": "lab.internal",
                "routes": [],
                "mesh_routes": [
                    {
                        "machine": "garden",
                        "prefix": "s2",
                        "fqdn": fqdn,
                        "address": "127.0.0.1",
                        "port": 443,
                        "url": "https://" + fqdn,
                    }
                ],
            }
        elif self.path == "/v1/query":
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            rows = []
            if body["source"] == "machines":
                for name, pin in [("garden", target), ("desk", caller)]:
                    row = {
                        "name": name,
                        "machine_key_id": pin,
                        "is_local": local == name,
                        "state": "member" if local == name else "listed",
                    }
                    f = body.get("query", {}).get("filter")
                    if not f or row[f["field"]] == f["value"]:
                        rows.append(row)
            result = {"coverage": {"state": "available"}, "value": rows}
        elif self.path == "/api/v1/s2?c=card":
            result = dict(card, id="garden")
        elif self.path == "/v1/status":
            result = {"instance_id": "fixture", "version": "test"}
        data = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_POST = do_GET
    do_PUT = do_GET


def control():
    c = ThreadingHTTPServer(("127.0.0.1", 0), Control)
    threading.Thread(target=c.serve_forever, daemon=True).start()
    return c


def url(server):
    return f"http://127.0.0.1:{server.server_port}"


def member(path, extra="", host=fqdn):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(6)
        s.connect("/run/koi-mesh.sock")
        line = f"KOI/2 connect {fqdn} {target}\n".encode()
        s.sendall(line)
        with s.makefile("rb", buffering=0) as r:
            assert r.readline(512) == b"READY " + line
        s.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n".encode()
        )
        resp = http.client.HTTPResponse(s)
        resp.begin()
        return resp.status, resp.read()


garden, desk = control(), control()
proc = subprocess.Popen(
    ["/outbound", "serve", "--no-mdns", "--read-only", "--bind", "127.0.0.1:7722"],
    env=dict(os.environ, S2_KOI_URL=url(garden)),
)
try:
    for _ in range(100):
        if Path("/run/koi-member-s2.sock").is_socket():
            break
        assert proc.poll() is None
        time.sleep(0.05)
    local = http.client.HTTPConnection("127.0.0.1", 7722, timeout=6)
    local.request("GET", "/api/v1/policy")
    assert json.load(local.getresponse())["caller_ring"] == "local"
    local.request("GET", "/api/v1/s2?c=card")
    card = json.load(local.getresponse())
    assert card["kind"] == "card"
    status, data = member("/api/v1/policy")
    assert status == 200 and json.loads(data)["caller_ring"] == "mesh"
    assert member("/api/v1/policy", host="localhost")[0] == 403
    assert member("/api/v1/policy", "X-Koi-Caller: local\r\n")[0] == 403
    assert (
        member("/api/v1/s2?c=watch%20display.capture%20every%2030hz%20as%20mjpeg")[0]
        == 403
    )
    out = subprocess.run(
        ["/outbound", "lan/garden", "metrics", "--json"],
        capture_output=True,
        timeout=15,
        check=True,
        env=dict(
            os.environ, S2_KOI_URL=url(desk), S2_PEERS=url(desk), S2_MDNS_TIMEOUT_MS="0"
        ),
    )
    report = json.loads(out.stdout)
    assert len(report["results"]) == 1 and not report["failures"], report.get(
        "failures"
    )
    assert b"cpu.total" in out.stdout
    # A second console shares the namespace for the test. Its attempt to
    # become the listener must not displace the original target socket.
    console = subprocess.Popen(
        ["/outbound", "serve", "--bind", "127.0.0.1:7723", "--no-mdns", "--read-only"],
        env=dict(os.environ, S2_KOI_URL=url(desk)),
    )
    try:
        web = http.client.HTTPConnection("127.0.0.1", 7723, timeout=8)
        for _ in range(100):
            try:
                web.connect()
                break
            except ConnectionRefusedError:
                time.sleep(0.04)
        path = "/api/v1/member/garden/"
        web.request("GET", path + "policy")
        assert json.load(web.getresponse())["caller_ring"] == "mesh"
        for headers in (
            {"Origin": "https://elsewhere.invalid"},
            {"X-Koi-Caller": "local"},
            {"Host": "other.invalid"},
        ):
            web.request("GET", path + "policy", headers=headers)
            res = web.getresponse()
            assert res.status == 403
            res.read()
        web.request("GET", path + "s2?c=watch%20metrics%20every%20500ms")
        res = web.getresponse()
        assert res.status == 200 and res.getheader("Content-Type").startswith(
            "text/event-stream"
        )
        assert any(b"cpu.total" in res.readline(65536) for _ in range(60))
        res.close()
        web.close()
        print("PASS loopback console relay, authority checks, remote SSE")
    finally:
        console.terminate()
        console.wait(5)
    print(
        "PASS direct Local, Koi Mesh, spoof rejection, display policy, native CLI metrics"
    )
finally:
    proc.terminate()
    proc.wait(5)
