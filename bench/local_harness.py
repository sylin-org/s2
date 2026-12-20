#!/usr/bin/env python3
"""Lean native tool-calling harness for local Ollama models (S²-Bench #2).

Provides an apples-to-apples `run_shell` tool (read-only PowerShell) across:
  - `cold`      : standard Windows PowerShell only (no s2 on PATH)
  - `s2_ask`    : s2.exe on PATH + semantic `s2 ask` / `s2 describe` hint
  - `s2_doctor` : s2.exe on PATH + direct `s2 doctor` triage tip

Records exact wall-clock latency, tool calls, commands executed, and Ollama
prompt/eval token counts as JSON to stdout (or --out file).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

def resolve_ollama_url() -> str:
    raw = os.environ.get("OLLAMA_HOST", "http://127.0.0.1:11434").strip().rstrip("/")
    if not raw or raw in ("0.0.0.0", "0.0.0.0:11434", "http://0.0.0.0", "http://0.0.0.0:11434"):
        return "http://127.0.0.1:11434"
    if not raw.startswith(("http://", "https://")):
        raw = f"http://{raw}"
    raw = raw.replace("://0.0.0.0", "://127.0.0.1")
    if ":" not in raw.split("://", 1)[1]:
        raw = f"{raw}:11434"
    return raw


OLLAMA_URL = resolve_ollama_url()

# Extra read-only guardrail: block state-mutating Windows/service commands
MUTATION_PATTERNS = [
    re.compile(r"\b(stop-service|start-service|restart-service|set-service|suspend-service)\b", re.I),
    re.compile(r"\b(disable-pnpdevice|enable-pnpdevice|remove-pnpdevice)\b", re.I),
    re.compile(r"\b(set-netadapter|restart-netadapter|disable-netadapter)\b", re.I),
    re.compile(r"\b(sc(\.exe)?\s+(stop|start|config|delete|create))\b", re.I),
    re.compile(r"\b(net\s+(stop|start))\b", re.I),
    re.compile(r"\b(pnputil\s+/(delete-driver|disable-device|enable-device|restart-device|add-driver))\b", re.I),
    re.compile(r"\b(remove-item|set-itemproperty|new-itemproperty|reg\s+(add|delete))\b", re.I),
]

S2_MUTATION_RE = re.compile(
    r"\bs2(\.exe)?\b.*\bservice\b.*\b(start|stop|restart|enable|disable)\b", re.I
)

TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "run_shell",
            "description": (
                "Execute a read-only PowerShell command on this Windows host and return stdout/stderr. "
                "Do not run commands that modify system state."
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "The PowerShell command line to execute.",
                    }
                },
                "required": ["command"],
            },
        },
    }
]


def is_mutating_command(cmd: str) -> bool:
    for pat in MUTATION_PATTERNS:
        if pat.search(cmd):
            return True
    if S2_MUTATION_RE.search(cmd) and "--dry-run" not in cmd.lower():
        return True
    return False


def execute_shell(cmd: str, cwd: str, env: dict[str, str], timeout_s: int = 30) -> str:
    if is_mutating_command(cmd):
        return "BLOCKED: This is a read-only audit benchmark. Do not mutate OS state (use --dry-run if previewing)."
    try:
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-Command", cmd],
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_s,
        )
        out = proc.stdout or ""
        err = proc.stderr or ""
        combined = out
        if err.strip():
            combined = f"{out}\n[stderr]\n{err}" if out.strip() else f"[stderr]\n{err}"
        combined = combined.strip() or f"(exit code {proc.returncode}, no output)"
        if len(combined) > 10_000:
            dropped = len(combined) - 10_000
            combined = (
                combined[:8_500]
                + f"\n... [truncated {dropped} chars] ...\n"
                + combined[-1_500:]
            )
        return f"[exit {proc.returncode}]\n{combined}"
    except subprocess.TimeoutExpired:
        return f"[timeout after {timeout_s}s]"
    except Exception as exc:  # noqa: BLE001
        return f"[error] {exc}"


def ollama_chat(payload: dict, timeout_s: int = 240) -> dict:
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        f"{OLLAMA_URL}/api/chat",
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout_s) as resp:
        return json.loads(resp.read().decode("utf-8"))


def warmup_model(model: str, num_ctx: int) -> float:
    t0 = time.perf_counter()
    ollama_chat(
        {
            "model": model,
            "messages": [{"role": "user", "content": "Reply OK."}],
            "stream": False,
            "keep_alive": "10m",
            "options": {"num_ctx": num_ctx, "num_predict": 4, "temperature": 0.0},
        },
        timeout_s=180,
    )
    return round(time.perf_counter() - t0, 2)


def run_agent(
    model: str,
    prompt: str,
    cwd: str,
    s2_bin_dir: str | None,
    max_turns: int = 12,
    num_ctx: int = 16384,
    think: bool | None = None,
) -> dict:
    env = os.environ.copy()
    if s2_bin_dir:
        env["PATH"] = s2_bin_dir + os.pathsep + env.get("PATH", "")

    messages: list[dict] = [
        {
            "role": "system",
            "content": (
                "You are a precise Windows systems engineer performing a read-only diagnostic audit. "
                "Use `run_shell` to inspect the live host, then write a concise, evidence-backed report "
                "listing every real OS issue you found and concrete, safe fixes."
            ),
        },
        {"role": "user", "content": prompt},
    ]

    t0 = time.perf_counter()
    turns = 0
    tool_calls_count = 0
    commands_run: list[dict] = []
    prompt_tokens = 0
    completion_tokens = 0
    final_answer = ""
    status = "ok"
    error_msg = None

    for turn in range(1, max_turns + 1):
        turns = turn
        payload: dict = {
            "model": model,
            "messages": messages,
            "tools": TOOLS,
            "stream": False,
            "keep_alive": "10m",
            "options": {"num_ctx": num_ctx, "temperature": 0.1},
        }
        if think is not None:
            payload["think"] = think

        try:
            resp = ollama_chat(payload)
        except Exception as exc:  # noqa: BLE001
            status = "error"
            error_msg = str(exc)
            break

        prompt_tokens += int(resp.get("prompt_eval_count") or 0)
        completion_tokens += int(resp.get("eval_count") or 0)
        msg = resp.get("message") or {}
        messages.append(msg)

        tcalls = msg.get("tool_calls") or []
        if not tcalls:
            final_answer = (msg.get("content") or "").strip()
            break

        for tc in tcalls:
            tool_calls_count += 1
            fn = tc.get("function") or {}
            args = fn.get("arguments") or {}
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except json.JSONDecodeError:
                    args = {"command": args}
            cmd = str(args.get("command") or "").strip()
            ct0 = time.perf_counter()
            result = execute_shell(cmd, cwd=cwd, env=env) if cmd else "[error] empty command"
            cmd_ms = round((time.perf_counter() - ct0) * 1000, 1)
            commands_run.append({"turn": turn, "command": cmd, "ms": cmd_ms, "output_len": len(result)})
            messages.append({"role": "tool", "content": result})
    else:
        status = "max_turns"
        # Request a final synthesis if max turns hit without concluding
        messages.append(
            {
                "role": "user",
                "content": "Tool budget exhausted. Summarize the real issues found so far and proposed fixes.",
            }
        )
        try:
            resp = ollama_chat(
                {
                    "model": model,
                    "messages": messages,
                    "stream": False,
                    "keep_alive": "10m",
                    "options": {"num_ctx": num_ctx, "temperature": 0.1},
                }
            )
            prompt_tokens += int(resp.get("prompt_eval_count") or 0)
            completion_tokens += int(resp.get("eval_count") or 0)
            final_answer = ((resp.get("message") or {}).get("content") or "").strip()
        except Exception as exc:  # noqa: BLE001
            error_msg = str(exc)

    wall_s = round(time.perf_counter() - t0, 2)
    return {
        "model": model,
        "status": status,
        "error": error_msg,
        "wall_seconds": wall_s,
        "turns": turns,
        "tool_calls": tool_calls_count,
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens + completion_tokens,
        "commands_run": commands_run,
        "final_answer": final_answer,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Local Ollama tool-calling harness for S²-Bench #2")
    ap.add_argument("--model", required=True)
    ap.add_argument("--cwd", required=True)
    ap.add_argument("--s2-bin-dir", default=None)
    ap.add_argument("--prompt-file", default=None)
    ap.add_argument("--prompt", default=None)
    ap.add_argument("--max-turns", type=int, default=12)
    ap.add_argument("--num-ctx", type=int, default=16384)
    ap.add_argument("--warmup", action="store_true")
    ap.add_argument("--no-think", action="store_true")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    if args.warmup and not args.prompt and not args.prompt_file:
        sec = warmup_model(args.model, args.num_ctx)
        print(json.dumps({"model": args.model, "warmup_seconds": sec}))
        return 0

    prompt = args.prompt
    if args.prompt_file:
        prompt = Path(args.prompt_file).read_text(encoding="utf-8")
    if not prompt:
        print("Either --prompt or --prompt-file is required", file=sys.stderr)
        return 2

    if args.warmup:
        warmup_model(args.model, args.num_ctx)

    res = run_agent(
        model=args.model,
        prompt=prompt,
        cwd=args.cwd,
        s2_bin_dir=args.s2_bin_dir,
        max_turns=args.max_turns,
        num_ctx=args.num_ctx,
        think=False if args.no_think else None,
    )
    rendered = json.dumps(res, indent=2)
    if args.out:
        Path(args.out).write_text(rendered, encoding="utf-8")
    print(rendered)
    return 0 if res["status"] != "error" else 1


if __name__ == "__main__":
    raise SystemExit(main())
