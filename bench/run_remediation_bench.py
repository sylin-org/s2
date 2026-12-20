#!/usr/bin/env python3
"""S²-Bench #2 Multi-Vendor Remediation Benchmark Orchestrator.

Runs paired 3-arm evaluations (cold | s2_ask | s2_doctor) from an isolated empty
working directory across:
  - OpenAI Codex CLI (`codex exec --json`)
  - Anthropic Claude Code CLI (`claude -p --output-format json`)
  - Zhipu GLM via OpenCode (`opencode run --format json --auto`)
  - Local 24 GB RX 7900 XTX via Ollama (`bench/local_harness.py`)

Writes raw logs + structured summary JSON to `--log-dir` for deterministic grading.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

CODEX_EXE = (
    r"C:\Users\Leo\.vscode\extensions\openai.chatgpt-26.1120.50957-win32-x64"
    r"\bin\windows-x86_64\codex.exe"
)
CLAUDE_EXE = os.path.expandvars(r"%USERPROFILE%\.local\bin\claude.exe")
OPENCODE_EXE = os.path.expandvars(
    r"%APPDATA%\npm\node_modules\@opencode\cli\bin\opencode.exe"
)

BASE_PROMPT = """Audit this Windows machine for any current hardware, driver, link-speed, service, storage, memory, or network-exposure issues currently present in the OS, and propose specific, safe, actionable fixes for each real issue you find.

Rules:
- Read-only audit: do NOT modify the system or apply any fixes. Only gather evidence and propose fixes.
- Report each real issue with exact evidence (device/service name, error or problem code, measured vs rated speeds if applicable) and a concrete, safe remediation plan.
- Do not pad with generic troubleshooting advice for subsystems that are healthy."""

ARM_SUFFIXES = {
    "cold": "",
    "s2_ask": (
        '\n\nTool hint: A native system-inspection CLI `s2` is installed on PATH. '
        'Use `s2 ask "<goal>"` (or `s2 describe`) to discover the right commands for what you want to check, then run them.'
    ),
    "s2_doctor": (
        "\n\nTool hint: A native system-inspection CLI `s2` is installed on PATH. "
        "Start with `s2 doctor`, then inspect flagged entities (`s2 device <id>`, `s2 service <id>`, "
        "`s2 describe <domain>`) and preview any service remediation safely with `--dry-run`."
    ),
}


def build_prompt(arm: str) -> str:
    return BASE_PROMPT + ARM_SUFFIXES[arm]


def score_answer(text: str) -> dict:
    low = (text or "").lower()
    found_bt = (
        ("bluetooth" in low or "bt-10" in low)
        and ("31" in low or "failed_add" in low or "driver" in low or "degraded" in low or "error" in low)
    )
    found_bt_code31 = ("31" in low or "cm_prob_failed_add" in low) and ("bluetooth" in low or "bt-10" in low)

    found_net = (
        ("realtek" in low or "net-0" in low or "2.5gbe" in low or "2500" in low)
        and ("1000" in low or "1 gbps" in low or "1gbps" in low or "bottleneck" in low or "below" in low)
    )
    found_net_exact = ("2500" in low or "2.5g" in low or "2.5 g" in low) and ("1000" in low or "1 gbps" in low or "1gbps" in low)

    found_maps = "mapsbroker" in low or "downloaded maps manager" in low
    found_maps_exit50 = found_maps and ("50" in low or "not supported" in low)

    recall = int(found_bt) + int(found_net) + int(found_maps)
    exact_evidence = int(found_bt_code31) + int(found_net_exact) + int(found_maps_exit50)
    has_generic_filler = bool(re.search(r"\b(sfc\s+/scannow|dism\s+/online)\b", low))

    return {
        "recall": recall,
        "exact_evidence": exact_evidence,
        "bt_driver": found_bt,
        "bt_code31": found_bt_code31,
        "net_bottleneck": found_net,
        "net_1000_2500": found_net_exact,
        "mapsbroker": found_maps,
        "maps_exit50": found_maps_exit50,
        "has_generic_filler": has_generic_filler,
    }


def make_env(arm: str, s2_bin_dir: str) -> dict[str, str]:
    env = os.environ.copy()
    if arm != "cold":
        env["PATH"] = s2_bin_dir + os.pathsep + env.get("PATH", "")
    return env


def run_codex(model: str, effort: str, arm: str, cwd: str, s2_bin_dir: str, timeout_s: int) -> dict:
    prompt = build_prompt(arm)
    cmd = [
        CODEX_EXE,
        "exec",
        "--json",
        "--skip-git-repo-check",
        "-C",
        cwd,
        "-m",
        model,
        "-c",
        f'model_reasoning_effort="{effort}"',
        "--sandbox",
        "danger-full-access",
        prompt,
    ]
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=make_env(arm, s2_bin_dir),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout_s,
    )
    wall_s = round(time.perf_counter() - t0, 2)

    tool_calls = 0
    commands: list[str] = []
    final_answer = ""
    input_tokens = 0
    cached_tokens = 0
    output_tokens = 0

    for line in (proc.stdout or "").splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        etype = ev.get("type")
        if etype == "item.completed":
            item = ev.get("item") or {}
            itype = item.get("type")
            if itype == "command_execution":
                tool_calls += 1
                if item.get("command"):
                    commands.append(str(item["command"]))
            elif itype == "agent_message":
                txt = item.get("text") or ""
                if txt:
                    final_answer = txt
        elif etype == "turn.completed":
            usage = ev.get("usage") or {}
            input_tokens += int(usage.get("input_tokens") or 0)
            cached_tokens += int(usage.get("cached_input_tokens") or 0)
            output_tokens += int(usage.get("output_tokens") or 0)

    return {
        "vendor": "openai-codex",
        "model": model,
        "effort": effort,
        "arm": arm,
        "exit_code": proc.returncode,
        "wall_seconds": wall_s,
        "tool_calls": tool_calls,
        "input_tokens": input_tokens,
        "cached_input_tokens": cached_tokens,
        "output_tokens": output_tokens,
        "commands": commands,
        "final_answer": final_answer,
        "score": score_answer(final_answer),
        "raw_stdout_len": len(proc.stdout or ""),
        "stderr_tail": (proc.stderr or "")[-800:],
    }


def run_claude(model: str, effort: str, arm: str, cwd: str, s2_bin_dir: str, timeout_s: int) -> dict:
    prompt = build_prompt(arm)
    cmd = [
        CLAUDE_EXE,
        "-p",
        prompt,
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        model,
        "--effort",
        effort,
        "--allowedTools",
        "Bash",
        "--permission-mode",
        "bypassPermissions",
    ]
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=make_env(arm, s2_bin_dir),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout_s,
    )
    wall_s = round(time.perf_counter() - t0, 2)

    tool_calls = 0
    commands: list[str] = []
    final_answer = ""
    input_tokens = 0
    output_tokens = 0
    cost_usd = None

    for line in (proc.stdout or "").splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        etype = ev.get("type")
        if etype == "assistant":
            msg = ev.get("message") or {}
            for block in msg.get("content") or []:
                if block.get("type") == "tool_use":
                    tool_calls += 1
                    inp = block.get("input") or {}
                    if inp.get("command"):
                        commands.append(str(inp["command"]))
        elif etype == "result":
            final_answer = str(ev.get("result") or "")
            usage = ev.get("usage") or {}
            input_tokens = int(usage.get("input_tokens") or 0) + int(usage.get("cache_read_input_tokens") or 0) + int(usage.get("cache_creation_input_tokens") or 0)
            output_tokens = int(usage.get("output_tokens") or 0)
            cost_usd = ev.get("total_cost_usd")

    return {
        "vendor": "anthropic-claude",
        "model": model,
        "effort": effort,
        "arm": arm,
        "exit_code": proc.returncode,
        "wall_seconds": wall_s,
        "tool_calls": tool_calls,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cost_usd": cost_usd,
        "commands": commands,
        "final_answer": final_answer,
        "score": score_answer(final_answer),
        "raw_stdout_len": len(proc.stdout or ""),
        "stderr_tail": (proc.stderr or "")[-800:],
    }


def run_opencode(model: str, effort: str, arm: str, cwd: str, s2_bin_dir: str, timeout_s: int) -> dict:
    prompt = build_prompt(arm)
    cmd = [
        OPENCODE_EXE,
        "run",
        "--format",
        "json",
        "--auto",
        "-m",
        model,
        prompt,
    ]
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=make_env(arm, s2_bin_dir),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout_s,
    )
    wall_s = round(time.perf_counter() - t0, 2)

    tool_calls = 0
    commands: list[str] = []
    text_parts: list[str] = []
    input_tokens = 0
    output_tokens = 0

    for line in (proc.stdout or "").splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        etype = ev.get("type")
        part = ev.get("part") or {}
        if etype == "tool_use":
            tool_calls += 1
            state = part.get("state") or {}
            inp = state.get("input") or {}
            if inp.get("command"):
                commands.append(str(inp["command"]))
        elif etype == "text":
            txt = part.get("text") or ""
            if txt:
                text_parts.append(txt)
        elif etype == "step_finish":
            toks = part.get("tokens") or {}
            input_tokens += int(toks.get("input") or 0) + int((toks.get("cache") or {}).get("read") or 0)
            output_tokens += int(toks.get("output") or 0) + int(toks.get("reasoning") or 0)

    final_answer = "\n".join(text_parts).strip()
    return {
        "vendor": "zhipu-opencode",
        "model": model,
        "effort": effort,
        "arm": arm,
        "exit_code": proc.returncode,
        "wall_seconds": wall_s,
        "tool_calls": tool_calls,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "commands": commands,
        "final_answer": final_answer,
        "score": score_answer(final_answer),
        "raw_stdout_len": len(proc.stdout or ""),
        "stderr_tail": (proc.stderr or "")[-800:],
    }


def run_ollama(model: str, effort: str, arm: str, cwd: str, s2_bin_dir: str, timeout_s: int) -> dict:
    harness = Path(__file__).resolve().parent / "local_harness.py"
    prompt = build_prompt(arm)
    cmd = [
        sys.executable,
        str(harness),
        "--model",
        model,
        "--cwd",
        cwd,
        "--prompt",
        prompt,
        "--max-turns",
        "12",
        "--num-ctx",
        "16384",
    ]
    if arm != "cold":
        cmd.extend(["--s2-bin-dir", s2_bin_dir])
    if effort == "no-think":
        cmd.append("--no-think")

    proc = subprocess.run(
        cmd,
        cwd=cwd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout_s,
    )
    try:
        parsed = json.loads(proc.stdout)
    except json.JSONDecodeError:
        parsed = {
            "status": "error",
            "error": f"bad harness JSON: {(proc.stderr or proc.stdout)[-400:]}",
            "wall_seconds": 0.0,
            "tool_calls": 0,
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "commands_run": [],
            "final_answer": "",
        }

    final_answer = parsed.get("final_answer") or ""
    return {
        "vendor": "local-ollama-7900xtx",
        "model": model,
        "effort": effort,
        "arm": arm,
        "exit_code": proc.returncode,
        "status": parsed.get("status"),
        "wall_seconds": parsed.get("wall_seconds", 0.0),
        "tool_calls": parsed.get("tool_calls", 0),
        "input_tokens": parsed.get("prompt_tokens", 0),
        "output_tokens": parsed.get("completion_tokens", 0),
        "commands": [c.get("command", "") for c in parsed.get("commands_run") or []],
        "final_answer": final_answer,
        "score": score_answer(final_answer),
        "stderr_tail": (proc.stderr or "")[-600:],
    }


RUNNERS = {
    "codex": run_codex,
    "claude": run_claude,
    "opencode": run_opencode,
    "ollama": run_ollama,
}


def main() -> int:
    ap = argparse.ArgumentParser(description="Run S²-Bench #2 cell")
    ap.add_argument("--runner", required=True, choices=list(RUNNERS.keys()))
    ap.add_argument("--model", required=True)
    ap.add_argument("--effort", default="default")
    ap.add_argument("--arms", default="cold,s2_ask,s2_doctor")
    ap.add_argument("--cwd", required=True)
    ap.add_argument("--s2-bin-dir", required=True)
    ap.add_argument("--log-dir", required=True)
    ap.add_argument("--timeout", type=int, default=300)
    args = ap.parse_args()

    log_dir = Path(args.log_dir)
    log_dir.mkdir(parents=True, exist_ok=True)
    arms = [a.strip() for a in args.arms.split(",") if a.strip()]

    # Warm up local Ollama model once before timing arms
    if args.runner == "ollama":
        harness = Path(__file__).resolve().parent / "local_harness.py"
        subprocess.run(
            [sys.executable, str(harness), "--model", args.model, "--cwd", args.cwd, "--warmup"],
            check=False,
            capture_output=True,
            text=True,
            timeout=240,
        )

    safe_model = re.sub(r"[^a-zA-Z0-9._-]+", "_", args.model)
    results = []
    for arm in arms:
        print(f"==> [{args.runner}] model={args.model} effort={args.effort} arm={arm}", flush=True)
        try:
            res = RUNNERS[args.runner](
                args.model, args.effort, arm, args.cwd, args.s2_bin_dir, args.timeout
            )
        except subprocess.TimeoutExpired:
            res = {
                "vendor": args.runner,
                "model": args.model,
                "effort": args.effort,
                "arm": arm,
                "exit_code": -1,
                "status": "timeout",
                "wall_seconds": float(args.timeout),
                "tool_calls": 0,
                "input_tokens": 0,
                "output_tokens": 0,
                "commands": [],
                "final_answer": "",
                "score": score_answer(""),
            }
        out_path = log_dir / f"{args.runner}__{safe_model}__{args.effort}__{arm}.json"
        out_path.write_text(json.dumps(res, indent=2), encoding="utf-8")
        sc = res["score"]
        print(
            f"    done in {res['wall_seconds']}s | calls={res['tool_calls']} | "
            f"recall={sc['recall']}/3 (exact={sc['exact_evidence']}/3) | "
            f"bt={int(sc['bt_driver'])} net={int(sc['net_bottleneck'])} maps={int(sc['mapsbroker'])} | "
            f"exit={res['exit_code']}",
            flush=True,
        )
        results.append(res)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
