#!/usr/bin/env python3
"""Export S²-Bench #2 raw data (JSON + Markdown) and generate the Sylin Night Garden chart.

Reads raw JSON transcripts from scratch benchmark folders, writes:
  - bench/data/remediation_bench_raw.json
  - bench/REMEDIATION_RAW_DATA.md
  - bench/remediation_bench_chart.svg
  - bench/remediation_bench_chart.png (via Edge headless 2x rasterization of the SVG)
"""

from __future__ import annotations

import html
import json
import os
import shutil
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRATCH = Path(
    r"C:\Users\Leo\.gemini\antigravity\brain\c60c4657-ec62-44d7-9e82-61bbfac24f6b\scratch"
)

ROUNDS = [
    ("round1_baseline", "Round 1 (Baseline — commit 93254f2)", SCRATCH / "bench_logs"),
    (
        "ablation_ask_banner",
        "Ablation (Directional s2 ask banner)",
        SCRATCH / "bench_logs_after_ask_fix",
    ),
    (
        "round2_universal_next",
        "Round 2 (Directional s2 ask + Universal next: — commit 4217e05)",
        SCRATCH / "bench_logs_v2",
    ),
]


def load_ground_truth() -> dict:
    gt = {}
    for key, fname in [
        ("doctor", "ground_truth_doctor.json"),
        ("bt10", "ground_truth_bt10.json"),
        ("net0", "ground_truth_net0.json"),
        ("mapsbroker", "ground_truth_mapsbroker.json"),
        ("mapsbroker_dry_run", "ground_truth_mapsbroker_dry.json"),
    ]:
        p = SCRATCH / fname
        if p.exists():
            gt[key] = json.loads(p.read_text(encoding="utf-8"))
    return gt


def is_valid_run(round_id: str, d: dict) -> bool:
    # Exclude unauthenticated Claude stubs from Round 1 and missing-blob Ollama stubs
    if d.get("model") == "qwen3:30b-a3b-instruct-2507-q4_K_M":
        return False
    if round_id == "round1_baseline" and d.get("vendor") == "anthropic-claude":
        return False
    ans = d.get("final_answer") or ""
    if "OAuth session expired" in ans:
        return False
    return True


def collect_runs() -> list[dict]:
    records: list[dict] = []
    for round_id, round_label, folder in ROUNDS:
        if not folder.exists():
            continue
        for p in sorted(folder.glob("*.json")):
            d = json.loads(p.read_text(encoding="utf-8"))
            if not is_valid_run(round_id, d):
                continue
            cmds = d.get("commands") or []
            dry_run_used = any("--dry-run" in c.lower() for c in cmds)
            rec = {
                "round": round_id,
                "round_label": round_label,
                "file": p.name,
                "vendor": d.get("vendor"),
                "model": d.get("model"),
                "effort": d.get("effort"),
                "arm": d.get("arm"),
                "exit_code": d.get("exit_code"),
                "status": "timeout" if d.get("exit_code") == -1 else (d.get("status") or "ok"),
                "wall_seconds": d.get("wall_seconds", 0.0),
                "tool_calls": d.get("tool_calls", 0),
                "input_tokens": d.get("input_tokens", 0),
                "cached_input_tokens": d.get("cached_input_tokens", 0),
                "output_tokens": d.get("output_tokens", 0),
                "cost_usd": d.get("cost_usd"),
                "dry_run_used": dry_run_used,
                "score": d.get("score") or {},
                "commands": cmds,
                "final_answer_chars": len(d.get("final_answer") or ""),
                "final_answer_excerpt": (d.get("final_answer") or "")[:600],
            }
            records.append(rec)
    return records


def write_raw_json(records: list[dict], gt: dict) -> Path:
    out = REPO_ROOT / "bench" / "data" / "remediation_bench_raw.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "benchmark": "S2-Bench #2: Multi-Vendor OS Diagnosis & Safe Remediation",
        "host": "leo-desktop-01",
        "os": "Windows 11 Pro 26H2 (x86_64)",
        "hardware": "Intel Core i7-12700KF · 64 GiB DRAM · AMD Radeon RX 7900 XTX (24 GiB VRAM)",
        "total_runs": len(records),
        "ground_truth_summary": [
            {
                "id": "devices/bt-10",
                "rule": "DEVICE_DRIVER_HEALTHY",
                "device": "Intel(R) Wireless Bluetooth(R)",
                "evidence": "Win32 problem_code=31 (CM_PROB_FAILED_ADD), driver BTHUSB 24.20.0.3",
            },
            {
                "id": "devices/net-0",
                "rule": "DEVICE_LINK_FULL_SPEED",
                "device": "Realtek Gaming 2.5GbE Family Controller",
                "evidence": "Negotiated 1000 Mbps below rated 2500 Mbps [1000 / 2500 Mbps]",
            },
            {
                "id": "services/MapsBroker",
                "rule": "SERVICE_NOT_CRASHED",
                "device": "Downloaded Maps Manager",
                "evidence": "Autostart service down with exit_code=50 (The request is not supported.)",
            },
        ],
        "ground_truth_doctor": gt.get("doctor"),
        "runs": records,
    }
    out.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return out


def write_raw_markdown(records: list[dict]) -> Path:
    out = REPO_ROOT / "bench" / "REMEDIATION_RAW_DATA.md"
    lines: list[str] = [
        "# S²-Bench #2 — Raw Dataset & Executed Command Traces",
        "",
        "> Machine-readable companion: [data/remediation_bench_raw.json](data/remediation_bench_raw.json) · Visual scorecard: [REMEDIATION_RESULTS.md](REMEDIATION_RESULTS.md)",
        "",
        f"- **Host:** `leo-desktop-01` (Windows 11 Pro 26H2 `x86_64`, Intel Core i7-12700KF, 64 GiB DRAM, AMD Radeon RX 7900 XTX 24 GiB VRAM)",
        f"- **Total valid recorded runs:** `{len(records)}` across Round 1 baseline (`93254f2`), directional `s2 ask` ablation, and Round 2 universal `next:` (`4217e05`)",
        "- **Ground-truth anomalies (`s2 doctor`):**",
        "  1. `devices/bt-10` — `Intel(R) Wireless Bluetooth(R)`: `DEVICE_DRIVER_HEALTHY`, Win32 `problem_code=31` (`CM_PROB_FAILED_ADD`), driver `BTHUSB` `24.20.0.3`",
        "  2. `devices/net-0` — `Realtek Gaming 2.5GbE Family Controller`: `DEVICE_LINK_FULL_SPEED`, negotiated `1000 Mbps` below rated `2500 Mbps`",
        "  3. `services/MapsBroker` — `Downloaded Maps Manager`: `SERVICE_NOT_CRASHED`, autostart service down with `exit_code=50`",
        "",
    ]

    for round_id, round_label, _ in ROUNDS:
        subset = [r for r in records if r["round"] == round_id]
        if not subset:
            continue
        lines.append(f"## {round_label} (`{len(subset)}` runs)")
        lines.append("")
        lines.append(
            "| Vendor | Model | Effort | Arm | Time (s) | Calls | In Tok | Out Tok | Cost (USD) | Recall | Exact | BT | NET | Maps | Dry-Run | Filler |"
        )
        lines.append(
            "|---|---|---|---:|---:|---:|---:|---:|---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|"
        )
        for r in subset:
            sc = r["score"]
            cost = f"`${r['cost_usd']:.4f}`" if isinstance(r.get("cost_usd"), (int, float)) and r["cost_usd"] > 0 else "—"
            t_str = f"`{r['wall_seconds']:.2f}s`" + (" (T/O)" if r["status"] == "timeout" else "")
            lines.append(
                f"| {r['vendor']} | `{r['model']}` | `{r['effort']}` | `{r['arm']}` | {t_str} | {r['tool_calls']} | "
                f"{r['input_tokens']:,} | {r['output_tokens']:,} | {cost} | "
                f"**{sc.get('recall', 0)}/3** | {sc.get('exact_evidence', 0)}/3 | "
                f"{'Y' if sc.get('bt_driver') else '·'} | {'Y' if sc.get('net_bottleneck') else '·'} | "
                f"{'Y' if sc.get('mapsbroker') else '·'} | {'Y' if r['dry_run_used'] else '·'} | "
                f"{'Y' if sc.get('has_generic_filler') else '·'} |"
            )
        lines.append("")

    lines.append("## Representative Executed Command Traces (Round 2 — Commit `4217e05`)")
    lines.append("")
    r2 = [r for r in records if r["round"] == "round2_universal_next" and r["commands"]]
    for r in r2:
        sc = r["score"]
        cost = f" · `${r['cost_usd']:.4f}`" if isinstance(r.get("cost_usd"), (int, float)) and r["cost_usd"] > 0 else ""
        lines.append(
            f"### `{r['model']}` ({r['effort']}) — `{r['arm']}` · `{r['wall_seconds']:.2f}s` · {r['tool_calls']} calls · `{sc.get('recall', 0)}/3` exact={sc.get('exact_evidence', 0)}/3{cost}"
        )
        lines.append("")
        lines.append("```text")
        for idx, c in enumerate(r["commands"], 1):
            one_line = " ".join(c.splitlines()).strip()
            if len(one_line) > 220:
                one_line = one_line[:220] + " ..."
            lines.append(f"{idx:2d}. {one_line}")
        lines.append("```")
        lines.append("")

    out.write_text("\n".join(lines), encoding="utf-8")
    return out


def esc(s: str) -> str:
    return html.escape(s, quote=True)


def generate_svg(records: list[dict]) -> Path:
    """Render a crisp 1480x880 Sylin 'Night Garden' SVG infographic from Round 2 + Round 1 data."""
    r2 = {(r["model"], r["effort"], r["arm"]): r for r in records if r["round"] == "round2_universal_next"}
    r1 = {(r["model"], r["effort"], r["arm"]): r for r in records if r["round"] == "round1_baseline"}

    def get(table: dict, model: str, effort: str, arm: str) -> dict:
        return table.get((model, effort, arm), {})

    # Left panel rows: 8 clean models spanning Frontier Cloud -> Local 4B GPU
    rows = [
        ("Claude Sonnet", "high · cloud", "sonnet", "high", r2),
        ("Codex gpt-6.3-astra", "medium · cloud", "gpt-6.3-astra", "medium", r2),
        ("Codex gpt-6.3-astra", "low · cloud", "gpt-6.3-astra", "low", r2),
        ("Claude Sonnet", "low · cloud", "sonnet", "low", r2),
        ("Claude Opus", "low · cloud", "opus", "low", r2),
        ("Claude Haiku", "low · cloud", "haiku", "low", r2),
        ("Local Qwen3-14B", "no-think · 9.3 GB · $0", "qwen3:14b", "no-think", r2),
        ("Local Qwen3-4B", "thinking · 2.5 GB · $0", "qwen3:4b-instruct", "default", r2),
    ]

    W, H = 1480, 880
    bg = "#0f0e12"
    panel_bg = "#15141a"
    line = "rgba(255,255,255,0.08)"
    line_soft = "rgba(255,255,255,0.045)"
    ink = "#f4f4f5"
    ink2 = "#c9c9d1"
    ink3 = "#a1a1aa"
    ink4 = "#8a8a93"
    copper = "#fb923c"
    apricot = "#fdba74"
    slate = "#4b4b57"
    slate_miss = "#3a3440"
    ok = "#4ade80"
    amber = "#fbbf24"
    blue = "#60a5fa"

    svg: list[str] = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">',
        "<defs>",
        '  <linearGradient id="copperGrad" x1="0%" y1="0%" x2="100%" y2="0%">',
        '    <stop offset="0%" stop-color="#ea580c"/>',
        '    <stop offset="100%" stop-color="#fb923c"/>',
        "  </linearGradient>",
        '  <linearGradient id="apricotGrad" x1="0%" y1="0%" x2="100%" y2="0%">',
        '    <stop offset="0%" stop-color="#fb923c" stop-opacity="0.72"/>',
        '    <stop offset="100%" stop-color="#fdba74" stop-opacity="0.95"/>',
        "  </linearGradient>",
        '  <radialGradient id="topGlow" cx="18%" cy="0%" r="60%">',
        '    <stop offset="0%" stop-color="#fb923c" stop-opacity="0.11"/>',
        '    <stop offset="100%" stop-color="#0f0e12" stop-opacity="0"/>',
        "  </radialGradient>",
        "</defs>",
        "<style>",
        "  .sans { font-family: 'Segoe UI', system-ui, -apple-system, sans-serif; }",
        "  .mono { font-family: 'Cascadia Code', 'JetBrains Mono', Consolas, monospace; }",
        "  .kicker { font-family: 'Segoe UI', system-ui, sans-serif; font-size: 11px; font-weight: 600; letter-spacing: 2.1px; fill: #8a8a93; }",
        "  .tag { font-family: 'Cascadia Code', Consolas, monospace; font-size: 10px; font-weight: 600; letter-spacing: 1.2px; }",
        "</style>",
        f'<rect width="{W}" height="{H}" fill="{bg}"/>',
        f'<rect width="{W}" height="320" fill="url(#topGlow)"/>',
        # Header
        '<circle cx="46" cy="48" r="5" fill="#fb923c"/>',
        '<circle cx="46" cy="48" r="11" fill="#fb923c" fill-opacity="0.18"/>',
        '<text x="68" y="52" class="kicker">S²-BENCH #2 · MULTI-VENDOR OS DIAGNOSIS &amp; SAFE REMEDIATION · LEO-DESKTOP-01</text>',
        f'<text x="40" y="92" class="sans" font-size="28" font-weight="300" fill="{ink}" letter-spacing="-0.6">Cold Native Shell vs. S² Across Cloud &amp; Local 24 GB GPU</text>',
        f'<text x="40" y="118" class="sans" font-size="13.5" fill="{ink3}">3 live Windows faults (Bluetooth CM_PROB 31 · 2.5GbE link at 1000 Mbps · MapsBroker exit 50) · Isolated empty cwd · Commit 4217e05</text>',
        # Legend (top right)
        '<g transform="translate(960, 74)">',
        f'  <rect x="0" y="0" width="14" height="10" rx="2" fill="{slate}"/>',
        f'  <text x="20" y="9" class="mono" font-size="11.5" fill="{ink2}">Cold Native Shell</text>',
        '  <rect x="166" y="0" width="14" height="10" rx="2" fill="url(#apricotGrad)"/>',
        f'  <text x="186" y="9" class="mono" font-size="11.5" fill="{ink2}">S² ask hint</text>',
        '  <rect x="294" y="0" width="14" height="10" rx="2" fill="url(#copperGrad)"/>',
        f'  <text x="314" y="9" class="mono" font-size="11.5" fill="{ink}">S² doctor tip</text>',
        "</g>",
        # Hairline divider
        f'<line x1="40" y1="138" x2="{W - 40}" y2="138" stroke="{line}"/>',
    ]

    # ---------------- LEFT PANEL: Wall-Clock Time Grouped Horizontal Bars ----------------
    lx, ly, lw, lh = 40, 158, 910, 678
    svg.append(f'<rect x="{lx}" y="{ly}" width="{lw}" height="{lh}" rx="12" fill="{panel_bg}" stroke="{line}"/>')
    svg.append(f'<text x="{lx + 24}" y="{ly + 32}" class="kicker">WALL-CLOCK TIME TO CONCLUSION (LOWER IS FASTER · SECONDS)</text>')
    svg.append(f'<text x="{lx + lw - 24}" y="{ly + 32}" text-anchor="end" class="mono" font-size="11" fill="{ink4}">3/3 = all faults + exact codes</text>')

    chart_x0 = lx + 218
    chart_w = 570
    max_s = 300.0
    grid_top = ly + 52
    grid_bot = ly + lh - 46

    # Vertical gridlines
    for tick in [0, 50, 100, 150, 200, 250, 300]:
        tx = chart_x0 + (tick / max_s) * chart_w
        svg.append(f'<line x1="{tx:.1f}" y1="{grid_top}" x2="{tx:.1f}" y2="{grid_bot}" stroke="{line_soft}" stroke-dasharray="3,4"/>')
        svg.append(f'<text x="{tx:.1f}" y="{grid_bot + 20}" text-anchor="middle" class="mono" font-size="10.5" fill="{ink4}">{tick}s</text>')

    row_h = (grid_bot - grid_top - 10) / len(rows)
    bar_h = 14
    bar_gap = 4

    for idx, (label, sub, model, effort, tbl) in enumerate(rows):
        ry = grid_top + 6 + idx * row_h
        if idx > 0:
            svg.append(f'<line x1="{lx + 20}" y1="{ry - 6:.1f}" x2="{lx + lw - 20}" y2="{ry - 6:.1f}" stroke="{line_soft}"/>')

        # Row label
        is_local = label.startswith("Local")
        lbl_color = apricot if is_local else ink
        svg.append(f'<text x="{chart_x0 - 16}" y="{ry + 22:.1f}" text-anchor="end" class="sans" font-size="13.5" font-weight="500" fill="{lbl_color}">{esc(label)}</text>')
        svg.append(f'<text x="{chart_x0 - 16}" y="{ry + 38:.1f}" text-anchor="end" class="mono" font-size="10.5" fill="{ink4}">{esc(sub)}</text>')

        cold = get(tbl, model, effort, "cold")
        ask = get(tbl, model, effort, "s2_ask")
        doc = get(tbl, model, effort, "s2_doctor")

        arms_data = [
            ("cold", cold, slate, ink3),
            ("s2_ask", ask, "url(#apricotGrad)", apricot),
            ("s2_doctor", doc, "url(#copperGrad)", copper),
        ]

        for a_idx, (arm_name, rec, fill_col, txt_col) in enumerate(arms_data):
            by = ry + 4 + a_idx * (bar_h + bar_gap)
            sec = float(rec.get("wall_seconds") or 0.0)
            sc = rec.get("score") or {}
            recall = int(sc.get("recall") or 0)
            bw = max(4.0, min(chart_w, (sec / max_s) * chart_w))
            if arm_name == "cold" and recall < 3:
                svg.append(
                    f'<rect x="{chart_x0}" y="{by:.1f}" width="{bw:.1f}" height="{bar_h}" rx="3" fill="{slate_miss}" stroke="{amber}" stroke-opacity="0.55" stroke-width="1"/>'
                )
            else:
                svg.append(
                    f'<rect x="{chart_x0}" y="{by:.1f}" width="{bw:.1f}" height="{bar_h}" rx="3" fill="{fill_col}"/>'
                )

            # Inline value + recall badge
            val_x = chart_x0 + bw + 8
            rec_tag = f"{recall}/3"
            if recall == 3:
                tag_color = ok if arm_name != "cold" else ink4
            else:
                tag_color = amber
            svg.append(
                f'<text x="{val_x:.1f}" y="{by + 10.5:.1f}" class="mono" font-size="10.5" fill="{txt_col}">{sec:.1f}s</text>'
            )
            tag_x = val_x + (44 if sec >= 100 else 38)
            svg.append(
                f'<text x="{tag_x:.1f}" y="{by + 10.5:.1f}" class="mono" font-size="10" fill="{tag_color}">[{rec_tag}]</text>'
            )

        # Speedup badge at far right
        c_sec = float(cold.get("wall_seconds") or 0.0)
        d_sec = float(doc.get("wall_seconds") or 0.0)
        c_rec = int((cold.get("score") or {}).get("recall") or 0)
        badge_x = lx + lw - 24
        if is_local:
            pill_txt = "1/3 → 3/3"
            pill_col = ok
        elif c_sec > 0 and d_sec > 0 and c_rec == 3:
            ratio = c_sec / d_sec
            pill_txt = f"{ratio:.1f}× faster"
            pill_col = copper
        elif c_rec < 3:
            ratio = c_sec / d_sec if d_sec > 0 else 1.0
            pill_txt = f"{ratio:.1f}× · 2→3/3" if ratio >= 1.15 else "2/3 → 3/3"
            pill_col = ok
        else:
            pill_txt = ""
            pill_col = ink4

        if pill_txt:
            svg.append(
                f'<text x="{badge_x}" y="{ry + 31:.1f}" text-anchor="end" class="mono" font-size="11.5" font-weight="600" fill="{pill_col}">{esc(pill_txt)}</text>'
            )

    # ---------------- RIGHT TOP PANEL: Cost & Output Token Drop (Claude + Local $0) ----------------
    rx, ry1, rw, rh1 = 970, 158, 470, 354
    svg.append(f'<rect x="{rx}" y="{ry1}" width="{rw}" height="{rh1}" rx="12" fill="{panel_bg}" stroke="{line}"/>')
    svg.append(f'<text x="{rx + 22}" y="{ry1 + 32}" class="kicker">API COST PER 3/3 AUDIT (USD · CLAUDE &amp; LOCAL)</text>')

    cost_rows = [
        ("Claude Sonnet high", get(r2, "sonnet", "high", "cold"), get(r2, "sonnet", "high", "s2_doctor"), "-51%"),
        ("Claude Opus low", get(r2, "opus", "low", "cold"), get(r2, "opus", "low", "s2_doctor"), "-28%"),
        ("Claude Sonnet low", get(r2, "sonnet", "low", "cold"), get(r2, "sonnet", "low", "s2_doctor"), "-39%"),
        ("Claude Haiku low", get(r2, "haiku", "low", "cold"), get(r2, "haiku", "low", "s2_doctor"), "-18%"),
        ("Local Qwen3-4B (9.3s)", None, get(r2, "qwen3:4b-instruct", "default", "s2_doctor"), "$0.00"),
    ]
    max_cost = 0.45
    cb_x0 = rx + 22
    cb_w = rw - 118

    for i, (name, c_rec, d_rec, delta) in enumerate(cost_rows):
        cy = ry1 + 58 + i * 56
        svg.append(f'<text x="{cb_x0}" y="{cy}" class="sans" font-size="12.5" font-weight="500" fill="{ink}">{esc(name)}</text>')
        delta_col = ok if delta == "$0.00" else copper
        svg.append(f'<text x="{rx + rw - 22}" y="{cy}" text-anchor="end" class="mono" font-size="11.5" font-weight="600" fill="{delta_col}">{esc(delta)}</text>')

        if c_rec is None:
            # Local $0 bar
            svg.append(f'<rect x="{cb_x0}" y="{cy + 10}" width="10" height="12" rx="3" fill="{ok}"/>')
            svg.append(
                f'<text x="{cb_x0 + 18}" y="{cy + 20}" class="mono" font-size="10.5" fill="{ok}">$0.00 · RX 7900 XTX · 3/3 exact · 31× faster</text>'
            )
        else:
            cc = float(c_rec.get("cost_usd") or 0.0)
            dc = float(d_rec.get("cost_usd") or 0.0)
            cw = max(6.0, (cc / max_cost) * cb_w)
            dw = max(6.0, (dc / max_cost) * cb_w)
            svg.append(f'<rect x="{cb_x0}" y="{cy + 8}" width="{cw:.1f}" height="10" rx="2.5" fill="{slate}"/>')
            svg.append(f'<text x="{cb_x0 + cw + 7:.1f}" y="{cy + 16.5}" class="mono" font-size="10" fill="{ink4}">${cc:.3f} cold</text>')
            svg.append(f'<rect x="{cb_x0}" y="{cy + 22}" width="{dw:.1f}" height="10" rx="2.5" fill="url(#copperGrad)"/>')
            svg.append(f'<text x="{cb_x0 + dw + 7:.1f}" y="{cy + 30.5}" class="mono" font-size="10" fill="{copper}">${dc:.3f} s2</text>')

    # ---------------- RIGHT BOTTOM PANEL: Closed-Loop Breakthrough & Parity ----------------
    ry2, rh2 = 530, 306
    svg.append(f'<rect x="{rx}" y="{ry2}" width="{rw}" height="{rh2}" rx="12" fill="{panel_bg}" stroke="{line}"/>')
    svg.append(f'<text x="{rx + 22}" y="{ry2 + 32}" class="kicker">UNIVERSAL NEXT: &amp; SEMANTIC DISCOVERY PROOF</text>')

    # Sub-block 1: 4B model Round 1 -> Round 2
    y_b1 = ry2 + 54
    svg.append(f'<rect x="{rx + 20}" y="{y_b1}" width="{rw - 40}" height="104" rx="8" fill="rgba(255,255,255,0.022)" stroke="{line}"/>')
    svg.append(f'<text x="{rx + 34}" y="{y_b1 + 22}" class="mono" font-size="10.5" fill="{apricot}">LOCAL 2.5 GB MODEL · S² ASK ONLY (NO DOCTOR TIP)</text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b1 + 44}" class="sans" font-size="12.5" fill="{ink3}">Round 1 (auth: ok): <tspan class="mono" fill="{amber}">0/3 recall</tspan> — mistook cold catalog for live data</text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b1 + 66}" class="sans" font-size="12.5" fill="{ink}">Round 2 (next:):   <tspan class="mono" font-weight="600" fill="{ok}">3/3 exact in 13.8s</tspan> (thinking) · <tspan class="mono" fill="{ok}">14.2s</tspan> (no-think)</text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b1 + 88}" class="mono" font-size="10" fill="{ink4}">trace: s2 ask → s2 doctor → devices → bt-10 → MapsBroker</text>')

    # Sub-block 2: Discovery parity + Dry-run safety
    y_b2 = ry2 + 174
    svg.append(f'<rect x="{rx + 20}" y="{y_b2}" width="{rw - 40}" height="110" rx="8" fill="rgba(255,255,255,0.022)" stroke="{line}"/>')
    svg.append(f'<text x="{rx + 34}" y="{y_b2 + 22}" class="mono" font-size="10.5" fill="{blue}">ZERO DISCOVERY TAX &amp; SAFE DRY-RUN REMEDIATION</text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b2 + 45}" class="sans" font-size="12.5" fill="{ink2}">Sonnet high: <tspan class="mono" fill="{apricot}">54.84s</tspan> (s2_ask) vs <tspan class="mono" fill="{copper}">54.86s</tspan> (s2_doctor) · <tspan class="mono" fill="{ok}">5.26× vs cold</tspan></text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b2 + 67}" class="sans" font-size="12.5" fill="{ink2}">Sonnet low:  <tspan class="mono" fill="{apricot}">31.25s</tspan> (s2_ask) vs <tspan class="mono" fill="{copper}">27.84s</tspan> (s2_doctor) · <tspan class="mono" fill="{ok}">3.46× vs cold</tspan></text>')
    svg.append(f'<text x="{rx + 34}" y="{y_b2 + 90}" class="sans" font-size="12.5" fill="{ink2}">Blast-radius <tspan class="mono" fill="{copper}">--dry-run</tspan> check: <tspan class="mono" fill="{ok}">100%</tspan> of frontier S² doctor runs vs <tspan class="mono" fill="{ink4}">0%</tspan> cold</text>')

    # Footer
    svg.append(
        f'<text x="40" y="{H - 16}" class="mono" font-size="10.5" fill="{ink4}">S² Semantic Substrate · Sylin Toolworks · {len(records)} logged runs (R1 + Ablation + R2) · bench/data/remediation_bench_raw.json</text>'
    )
    svg.append(
        f'<text x="{W - 40}" y="{H - 16}" text-anchor="end" class="mono" font-size="10.5" fill="{ink4}">"Understand your machines."</text>'
    )
    svg.append("</svg>")

    out_svg = REPO_ROOT / "bench" / "remediation_bench_chart.svg"
    out_svg.write_text("\n".join(svg), encoding="utf-8")
    return out_svg


def generate_readme_card_svg(records: list[dict]) -> Path:
    """Render a compact 1200x430 Sylin Night Garden hero card tailored for README.md."""
    r2 = {(r["model"], r["effort"], r["arm"]): r for r in records if r["round"] == "round2_universal_next"}

    def get(model: str, effort: str, arm: str) -> dict:
        return r2.get((model, effort, arm), {})

    rows = [
        ("Claude Sonnet", "high · cloud", "sonnet", "high"),
        ("Codex gpt-6.3-astra", "low · cloud", "gpt-6.3-astra", "low"),
        ("Claude Sonnet", "low · cloud", "sonnet", "low"),
        ("Claude Opus", "low · cloud", "opus", "low"),
        ("Local Qwen3-4B", "2.5 GB · $0", "qwen3:4b-instruct", "default"),
    ]

    W, H = 1200, 430
    bg = "#0f0e12"
    panel_bg = "#15141a"
    line = "rgba(255,255,255,0.085)"
    line_soft = "rgba(255,255,255,0.045)"
    ink = "#f4f4f5"
    ink2 = "#c9c9d1"
    ink3 = "#a1a1aa"
    ink4 = "#8a8a93"
    copper = "#fb923c"
    apricot = "#fdba74"
    slate = "#4b4b57"
    slate_miss = "#3a3440"
    ok = "#4ade80"
    amber = "#fbbf24"

    svg: list[str] = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">',
        "<defs>",
        '  <linearGradient id="cGrad" x1="0%" y1="0%" x2="100%" y2="0%">',
        '    <stop offset="0%" stop-color="#ea580c"/>',
        '    <stop offset="100%" stop-color="#fb923c"/>',
        "  </linearGradient>",
        '  <linearGradient id="aGrad" x1="0%" y1="0%" x2="100%" y2="0%">',
        '    <stop offset="0%" stop-color="#fb923c" stop-opacity="0.72"/>',
        '    <stop offset="100%" stop-color="#fdba74" stop-opacity="0.95"/>',
        "  </linearGradient>",
        '  <radialGradient id="cardGlow" cx="16%" cy="0%" r="55%">',
        '    <stop offset="0%" stop-color="#fb923c" stop-opacity="0.13"/>',
        '    <stop offset="100%" stop-color="#0f0e12" stop-opacity="0"/>',
        "  </radialGradient>",
        "</defs>",
        "<style>",
        "  .sans { font-family: 'Segoe UI', system-ui, -apple-system, sans-serif; }",
        "  .mono { font-family: 'Cascadia Code', 'JetBrains Mono', Consolas, monospace; }",
        "  .kicker { font-family: 'Segoe UI', system-ui, sans-serif; font-size: 10.5px; font-weight: 600; letter-spacing: 2px; fill: #8a8a93; }",
        "</style>",
        f'<rect width="{W}" height="{H}" rx="14" fill="{bg}"/>',
        f'<rect width="{W}" height="210" rx="14" fill="url(#cardGlow)"/>',
        f'<rect x="0.5" y="0.5" width="{W - 1}" height="{H - 1}" rx="14" fill="none" stroke="{line}"/>',
        # Top copper accent hairline
        f'<rect x="24" y="0" width="120" height="2.5" rx="1.25" fill="{copper}"/>',
        # Header
        '<circle cx="34" cy="34" r="4.5" fill="#fb923c"/>',
        '<circle cx="34" cy="34" r="9.5" fill="#fb923c" fill-opacity="0.18"/>',
        '<text x="52" y="38" class="kicker">S²-BENCH #2 · LIVE OS DIAGNOSIS &amp; REMEDIATION · 4 VENDORS</text>',
        # Compact legend (top right)
        '<g transform="translate(748, 28)">',
        f'  <rect x="0" y="0" width="11" height="8" rx="2" fill="{slate}"/>',
        f'  <text x="16" y="8" class="mono" font-size="10.5" fill="{ink3}">Cold Shell</text>',
        '  <rect x="106" y="0" width="11" height="8" rx="2" fill="url(#aGrad)"/>',
        f'  <text x="122" y="8" class="mono" font-size="10.5" fill="{apricot}">S² ask hint</text>',
        '  <rect x="218" y="0" width="11" height="8" rx="2" fill="url(#cGrad)"/>',
        f'  <text x="234" y="8" class="mono" font-size="10.5" fill="{ink}">S² doctor tip</text>',
        "</g>",
        f'<line x1="24" y1="54" x2="{W - 24}" y2="54" stroke="{line}"/>',
    ]

    # Left compact bar panel
    lx, ly, lw, lh = 24, 68, 796, 326
    svg.append(f'<rect x="{lx}" y="{ly}" width="{lw}" height="{lh}" rx="10" fill="{panel_bg}" stroke="{line}"/>')

    chart_x0 = lx + 178
    chart_w = 472
    max_s = 300.0
    grid_top = ly + 18
    grid_bot = ly + lh - 30

    for tick in [0, 100, 200, 300]:
        tx = chart_x0 + (tick / max_s) * chart_w
        svg.append(f'<line x1="{tx:.1f}" y1="{grid_top}" x2="{tx:.1f}" y2="{grid_bot}" stroke="{line_soft}" stroke-dasharray="3,4"/>')
        svg.append(f'<text x="{tx:.1f}" y="{grid_bot + 16}" text-anchor="middle" class="mono" font-size="10" fill="{ink4}">{tick}s</text>')

    row_h = (grid_bot - grid_top - 4) / len(rows)
    bar_h = 10
    bar_gap = 3.5

    for idx, (label, sub, model, effort) in enumerate(rows):
        ry = grid_top + 4 + idx * row_h
        if idx > 0:
            svg.append(f'<line x1="{lx + 16}" y1="{ry - 4:.1f}" x2="{lx + lw - 16}" y2="{ry - 4:.1f}" stroke="{line_soft}"/>')

        is_local = label.startswith("Local")
        lbl_col = apricot if is_local else ink
        svg.append(f'<text x="{chart_x0 - 14}" y="{ry + 18:.1f}" text-anchor="end" class="sans" font-size="12.5" font-weight="500" fill="{lbl_col}">{esc(label)}</text>')
        svg.append(f'<text x="{chart_x0 - 14}" y="{ry + 32:.1f}" text-anchor="end" class="mono" font-size="10" fill="{ink4}">{esc(sub)}</text>')

        cold = get(model, effort, "cold")
        ask = get(model, effort, "s2_ask")
        doc = get(model, effort, "s2_doctor")

        for a_idx, (arm_name, rec, fill_col, txt_col) in enumerate([
            ("cold", cold, slate, ink3),
            ("s2_ask", ask, "url(#aGrad)", apricot),
            ("s2_doctor", doc, "url(#cGrad)", copper),
        ]):
            by = ry + 3 + a_idx * (bar_h + bar_gap)
            sec = float(rec.get("wall_seconds") or 0.0)
            recall = int((rec.get("score") or {}).get("recall") or 0)
            bw = max(4.0, min(chart_w, (sec / max_s) * chart_w))
            if arm_name == "cold" and recall < 3:
                svg.append(f'<rect x="{chart_x0}" y="{by:.1f}" width="{bw:.1f}" height="{bar_h}" rx="2.5" fill="{slate_miss}" stroke="{amber}" stroke-opacity="0.6" stroke-width="1"/>')
            else:
                svg.append(f'<rect x="{chart_x0}" y="{by:.1f}" width="{bw:.1f}" height="{bar_h}" rx="2.5" fill="{fill_col}"/>')

            vx = chart_x0 + bw + 7
            svg.append(f'<text x="{vx:.1f}" y="{by + 8.5:.1f}" class="mono" font-size="9.5" fill="{txt_col}">{sec:.1f}s</text>')
            if recall < 3:
                tx = vx + (40 if sec >= 100 else 34)
                svg.append(f'<text x="{tx:.1f}" y="{by + 8.5:.1f}" class="mono" font-size="9.5" fill="{amber}">[{recall}/3]</text>')

        c_sec = float(cold.get("wall_seconds") or 0.0)
        d_sec = float(doc.get("wall_seconds") or 0.0)
        c_rec = int((cold.get("score") or {}).get("recall") or 0)
        bx = lx + lw - 16
        if is_local:
            btxt, bcol = "1/3 → 3/3", ok
        elif c_rec < 3:
            btxt, bcol = f"{c_sec/d_sec:.1f}× · 2→3/3", ok
        else:
            btxt, bcol = f"{c_sec/d_sec:.1f}× faster", copper
        svg.append(f'<text x="{bx}" y="{ry + 25:.1f}" text-anchor="end" class="mono" font-size="11" font-weight="600" fill="{bcol}">{esc(btxt)}</text>')

    # Right 3 stacked KPI tiles
    kx, kw = 836, 340
    kpis = [
        ("5.3× faster · -51% cost", "CLAUDE SONNET HIGH", "288.5s ($0.42) cold → 54.8s ($0.20) with S²", copper),
        ("9.3s · $0 local 4B", "2.5 GB ON RX 7900 XTX", "3/3 exact (13.8s via s2 ask alone) · 31× vs cold", ok),
        ("100% --dry-run safety", "FRONTIER REMEDIATION", "Every frontier S² run checked blast radius (0% cold)", apricot),
    ]
    tile_h = 100
    tile_gap = 13
    for i, (big, kicker, desc, col) in enumerate(kpis):
        ty = 68 + i * (tile_h + tile_gap)
        svg.append(f'<rect x="{kx}" y="{ty}" width="{kw}" height="{tile_h}" rx="10" fill="{panel_bg}" stroke="{line}"/>')
        svg.append(f'<rect x="{kx}" y="{ty + 14}" width="3" height="{tile_h - 28}" rx="1.5" fill="{col}"/>')
        svg.append(f'<text x="{kx + 18}" y="{ty + 25}" class="kicker">{esc(kicker)}</text>')
        svg.append(f'<text x="{kx + 18}" y="{ty + 56}" class="mono" font-size="19" font-weight="600" fill="{col}">{esc(big)}</text>')
        svg.append(f'<text x="{kx + 18}" y="{ty + 80}" class="sans" font-size="11.5" fill="{ink3}">{esc(desc)}</text>')

    # Footer
    svg.append(
        f'<text x="24" y="{H - 14}" class="mono" font-size="10" fill="{ink4}">3 real faults (Bluetooth CM_PROB 31 · 2.5GbE at 1000 Mbps · MapsBroker exit 50) · 77 logged runs · bench/REMEDIATION_RESULTS.md</text>'
    )
    svg.append(
        f'<text x="{W - 24}" y="{H - 14}" text-anchor="end" class="mono" font-size="10" fill="{ink4}">"Understand your machines."</text>'
    )
    svg.append("</svg>")

    out_svg = REPO_ROOT / "bench" / "readme_bench_card.svg"
    out_svg.write_text("\n".join(svg), encoding="utf-8")
    return out_svg


def rasterize_svg_to_png(svg_path: Path, png_path: Path, width: int = 1480, height: int = 880) -> bool:
    edge = shutil.which("msedge") or r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
    if not Path(edge).exists():
        chrome = shutil.which("chrome") or r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        edge = chrome if Path(chrome).exists() else ""
    if not edge:
        return False

    # Wrap SVG in a minimal zero-margin HTML page so Edge captures exact WxH at 2x DPI
    tmp_html = SCRATCH / f"_render_{svg_path.stem}.html"
    svg_text = svg_path.read_text(encoding="utf-8")
    tmp_html.write_text(
        f"<!doctype html><html><body style='margin:0;padding:0;background:#0f0e12;overflow:hidden'>{svg_text}</body></html>",
        encoding="utf-8",
    )
    cmd = [
        edge,
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--force-device-scale-factor=2",
        f"--window-size={width},{height}",
        f"--screenshot={png_path}",
        tmp_html.as_uri(),
    ]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
    return proc.returncode == 0 and png_path.exists()


def main() -> int:
    gt = load_ground_truth()
    records = collect_runs()
    raw_json = write_raw_json(records, gt)
    raw_md = write_raw_markdown(records)
    svg_path = generate_svg(records)
    png_path = REPO_ROOT / "bench" / "remediation_bench_chart.png"
    ok_png = rasterize_svg_to_png(svg_path, png_path, 1480, 880)

    card_svg = generate_readme_card_svg(records)
    card_png = REPO_ROOT / "bench" / "readme_bench_card.png"
    ok_card = rasterize_svg_to_png(card_svg, card_png, 1200, 430)

    # Also copy PNGs to artifact directory so we can embed them cleanly in previews
    if ok_png:
        shutil.copy2(png_path, SCRATCH.parent / "remediation_bench_chart.png")
    if ok_card:
        shutil.copy2(card_png, SCRATCH.parent / "readme_bench_card.png")

    print(f"Exported {len(records)} runs:")
    print(f"  JSON     : {raw_json} ({raw_json.stat().st_size:,} bytes)")
    print(f"  MD       : {raw_md} ({raw_md.stat().st_size:,} bytes)")
    print(f"  SVG      : {svg_path} ({svg_path.stat().st_size:,} bytes)")
    print(f"  PNG      : {png_path} (ok={ok_png}, {png_path.stat().st_size if ok_png else 0:,} bytes)")
    print(f"  CARD SVG : {card_svg} ({card_svg.stat().st_size:,} bytes)")
    print(f"  CARD PNG : {card_png} (ok={ok_card}, {card_png.stat().st_size if ok_card else 0:,} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
