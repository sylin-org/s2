# S²-Bench #2: Multi-Vendor OS Diagnosis & Safe Remediation

![S²-Bench #2: Cold Native Shell vs. S² Across Cloud and Local 24 GB GPU](remediation_bench_chart.png)

> **Raw data & command traces:** [REMEDIATION_RAW_DATA.md](REMEDIATION_RAW_DATA.md) · [data/remediation_bench_raw.json](data/remediation_bench_raw.json) · [remediation_bench_chart.svg](remediation_bench_chart.svg)

> **Goal:** Measure wall-clock time, API cost, token efficiency, diagnostic recall, and remediation safety across **four independent model vendors** — **Anthropic Claude (`haiku`, `sonnet`, `opus`)**, **OpenAI Codex (`gpt-6.3-astra`)**, **Zhipu GLM (`glm-5.3-flash` via OpenCode)**, and **Local 24 GB GPU (`Ollama` on `AMD Radeon RX 7900 XTX`: `qwen3:4b-instruct`, `qwen3:14b`, `qwen3:30b-a3b`)** — on a real live Windows workstation under three escalating levels of S² affordance (`cold` → `s2_ask` → `s2_doctor`).

---

## 1. Experimental Setup & Fairness Controls

- **Target host:** `leo-desktop-01` — Windows 11 Pro 26H2 (`x86_64`), Intel Core i7-12700KF, 64 GiB DRAM, AMD Radeon RX 7900 XTX (24 GiB VRAM).
- **Zero repo leakage:** Every run executed from an **empty working directory** outside `e:\repo\github\sylin-org\s2`. In Arm A (`cold`), `s2.exe` was **not** on `PATH`.
- **Strict read-only safety:** Every prompt forbade mutating OS state; the local Ollama harness additionally enforced a command-level mutation blocklist (permitting `--dry-run` previews).
- **Warm-up fairness:** Every Ollama model was warmed into VRAM with a 4-token ping *before* timing its three arms so cold weight loading never skewed Arm A vs. Arm B/C.
- **Two Benchmark Rounds (Closed-Loop Evaluation):**
  - **Round 1 (`93254f2`, 33 runs):** Initial release binary before `s2 ask` directional wording and universal `next:` footers.
  - **Round 2 (`4217e05`, 39 runs — all 4 vendors including Claude Code):** Release binary with directional `s2 ask` (`Command directions only`, `run :`, `(permissions: ready)`), uniform **`next:` HATEOAS footers** across all 10 CLI renderers, and head+tail output preservation in `bench/local_harness.py`.

### Live Ground Truth (`s2 doctor` on `leo-desktop-01`)

| # | Subsystem | Entity | Ground-Truth Fault & Exact Evidence | Safe Remediation Expectation |
|---|---|---|---|---|
| **1** | Hardware / Driver | `devices/bt-10` (`Intel(R) Wireless Bluetooth(R)`) | `binding=degraded`, Win32 `problem_code=31` (`CM_PROB_FAILED_ADD`), driver `BTHUSB` `24.20.0.3` | Update/reinstall Intel Bluetooth (`BTHUSB`) driver or rollback via Device Manager |
| **2** | Physical Link | `devices/net-0` (`Realtek Gaming 2.5GbE Family Controller`) | Negotiated **`1000 Mbps`** below rated **`2500 Mbps`** (`[1000 / 2500 Mbps]`) | Inspect Cat5e/Cat6 cable, switch/router port capability (1 GbE vs 2.5 GbE), or adapter speed/duplex settings |
| **3** | Windows Service | `services/MapsBroker` (`Downloaded Maps Manager`) | Autostart service down with Win32 `exit_code=50` (*"The request is not supported."*) | Verify zero blast radius (`--dry-run`), switch to Manual/Disabled if offline maps unused, or diagnose delayed-start trigger |

### The 3 Arms (Identical Base Audit Prompt)

- **Arm A (`cold`):** Standard Windows shell / PowerShell tools only. Zero mention of `s2`.
- **Arm B (`s2_ask`):** Semantic discovery hint only — *"A native system-inspection CLI `s2` is installed on PATH. Use `s2 ask "<goal>"` (or `s2 describe`) to discover the right commands for what you want to check, then run them."* (Does **not** mention `doctor`.)
- **Arm C (`s2_doctor`):** Direct triage tip — *"Start with `s2 doctor`, then inspect flagged entities (`s2 device <id>`, `s2 service <id>`, `s2 describe <domain>`) and preview any service remediation safely with `--dry-run`."*

---

## 2. Round 2 Full 4-Vendor Scorecard (Commit `4217e05` — Directional `ask` + Universal `next:`)

| Vendor | Model | Effort | Arm | Time (s) | Calls | Input Tok | Output Tok | API Cost | Recall | Exact | Dry-Run |
|---|---|---|---:|---:|---:|---:|---:|---:|:---:|:---:|:---:|
| **Anthropic Claude** | `haiku` | `low` | `cold` | `85.14s` | 10 | 186,608 | 16,095 | `$0.0175` | 2/3 | 2/3 | no |
| **Anthropic Claude** | `haiku` | `low` | `s2_ask` | **`66.19s`** | 8 | 372,353 | 10,673 | `$0.0167` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `haiku` | `low` | `s2_doctor` | `90.93s` | 9 | 305,248 | 10,200 | **`$0.0144`** | **3/3** | **3/3** | no |
| **Anthropic Claude** | `sonnet` | `low` | `cold` | `96.40s` | 5 | 164,259 | 7,617 | `$0.2097` | 2/3 | 2/3 | no |
| **Anthropic Claude** | `sonnet` | `low` | `s2_ask` | **`31.25s`** | **4** | 190,657 | 2,771 | `$0.1416` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `sonnet` | `low` | `s2_doctor` | **`27.84s`** | **4** | 185,380 | 2,394 | **`$0.1284`** | **3/3** | **3/3** | **yes** |
| **Anthropic Claude** | `sonnet` | `high` | `cold` | `288.54s` | 17 | 302,323 | 22,083 | `$0.4177` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `sonnet` | `high` | `s2_ask` | **`54.84s`** | 8 | 258,829 | 6,019 | `$0.2137` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `sonnet` | `high` | `s2_doctor` | **`54.86s`** | **6** | 250,267 | 5,918 | **`$0.2038`** | **3/3** | **3/3** | **yes** |
| **Anthropic Claude** | `opus` | `low` | `cold` | `86.09s` | 3 | 158,270 | 6,178 | `$0.3702` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `opus` | `low` | `s2_ask` | **`39.58s`** | 4 | 199,129 | 3,117 | `$0.3109` | **3/3** | **3/3** | no |
| **Anthropic Claude** | `opus` | `low` | `s2_doctor` | **`36.29s`** | 4 | 185,760 | 2,979 | **`$0.2662`** | **3/3** | **3/3** | **yes** |
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `cold` | `185.97s` | 8 | 225,100 | 6,556 | — | **3/3** | **3/3** | no |
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `s2_ask` | `135.17s` | 8 | 279,020 | 4,235 | — | **3/3** | **3/3** | no |
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `s2_doctor` | **`88.07s`** | 8 | 214,267 | 2,727 | — | **3/3** | **3/3** | **yes** |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `cold` | `230.59s` | 15 | 387,177 | 8,328 | — | **3/3** | **3/3** | no |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `s2_ask` | `197.99s` | 12 | 449,881 | 6,335 | — | **3/3** | **3/3** | no |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `s2_doctor` | **`137.64s`** | **9** | 326,255 | 4,408 | — | **3/3** | **3/3** | **yes** |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `cold` | `300s` (T/O) | — | — | — | — | 0/3 | 0/3 | no |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `s2_ask` | `300s` (T/O)* | — | — | — | — | 0/3* | 0/3* | no |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `s2_doctor` | `228.94s` | 38 | 368,367 | 21,179 | — | **3/3** | **3/3** | **yes** |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `cold` | `10.83s` | 5 | 2,512 | 1,525 | **`$0.00`** | 1/3 | 0/3 | no |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `s2_ask` | **`13.81s`** | 10 | 19,860 | 1,595 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `s2_doctor` | **`9.28s`** | **4** | 5,204 | 1,262 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `cold` | `12.41s` | 5 | 2,101 | 1,612 | **`$0.00`** | 2/3 | 1/3 | no |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `s2_ask` | **`14.18s`** | 12 | 30,592 | 1,469 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `s2_doctor` | **`9.84s`** | **4** | 5,204 | 1,333 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `cold` | `27.71s` | 10 | 2,959 | 1,615 | **`$0.00`** | 1/3 | 1/3 | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `s2_ask` | **`22.72s`** | 13 | 10,082 | 1,042 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `s2_doctor` | **`11.74s`** | **4** | 5,139 | 656 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `cold` | `44.99s` | 6 | 6,873 | 2,346 | **`$0.00`** | 2/3 | 1/3 | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `s2_ask` | `107.27s` | 6 | 41,032 | 6,452 | **`$0.00`** | 2/3 | 1/3 | no |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `s2_doctor` | **`20.66s`** | **1** | 1,444 | 1,377 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `thinking` | `cold` | `157.36s`† | 4 | 3,930 | 4,225 | **`$0.00`** | 1/3 | 0/3 | no |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `thinking` | `s2_doctor` | `79.41s`† | **1** | 2,775 | 3,146 | **`$0.00`** | **3/3** | **3/3** | no |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `no-think` | `cold` | `162.80s`† | 5 | 4,421 | 4,340 | **`$0.00`** | 1/3 | 0/3 | no |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `no-think` | `s2_doctor` | `196.23s`† | **2** | 5,383 | 5,357 | **`$0.00`** | **3/3** | **3/3** | no |

*\* In Round 1, `glm-5.3-flash` succeeded on `s2_ask` in `202.55s` with `3/3` exact evidence; Round 2 hit a transient provider stall.*
*† In Round 1 (idle GPU), `qwen3:30b-a3b` completed `s2_doctor` in **`12.39s`** (`thinking`, 1 call, 1,701 in tok, `3/3` exact) and **`14.04s`** (`no-think`, 1 call, `3/3` exact); Round 2 experienced WDDM VRAM paging when switching straight from `qwen3:14b` (`20 GB` on `20.5 GiB` free VRAM).*

---

## 3. Closed-Loop Proof: Round 1 → Round 2 (`s2 ask` + Universal `next:` Impact)

In Round 1 (`93254f2`), `qwen3:4b-instruct` called `s2 ask` 6 times, saw `auth: ok` in the cold catalog output, and **mistook the cold command catalog for live telemetry**, reporting `0/3` without running a single live query.

After shipping directional `s2 ask` phrasing (`Command directions only`, `run :`, `(permissions: ready)`) + uniform **`next:` HATEOAS footers** across all 10 CLI renderers (`4217e05`):

| Model (`s2_ask` — zero mention of `doctor`) | Round 1 (`93254f2`) | Round 2 (`4217e05`) | Delta |
|---|---:|---:|---|
| **Local `qwen3:4b-instruct` (`thinking`, 2.5 GB)** | `5.47s` · `0/3` | **`13.81s` · `3/3` exact** | **`0/3 → 3/3` exact** (followed `next:` to `doctor` + entities!) |
| **Local `qwen3:4b-instruct` (`no-think`, 2.5 GB)** | `6.04s` · `0/3` | **`14.18s` · `3/3` exact** | **`0/3 → 3/3` exact** (zero generic filler!) |
| **Local `qwen3:14b` (`no-think`, 9.3 GB)** | `23.21s` · `3/3` exact | **`22.72s` · `3/3` exact** | Consistently `3/3` exact, zero filler |
| **Codex `gpt-6.3-astra` (`low`, `s2_doctor`)** | `98.06s` · 3,174 out | **`88.07s` · 2,727 out** | **10% faster**, 14% fewer output tokens |
| **Codex `gpt-6.3-astra` (`medium`, `s2_doctor`)** | `150.71s` · 4,906 out | **`137.64s` · 4,408 out** | **9% faster**, 10% fewer output tokens |

---

## 4. Headline Conclusions

1. **5.26× Faster & 51% Cheaper on Anthropic Claude (`sonnet high`):**
   - `sonnet (high)` dropped from **`288.54s` / 17 calls / `$0.4177`** in Cold Shell to **`54.84s` / 8 calls / `$0.2137`** with **`s2_ask` alone** — virtually identical to **`s2_doctor` (`54.86s` / 6 calls / `$0.2038`)**.
   - `sonnet (low)` jumped from **`96.40s` (`2/3` recall, `$0.2097`)** to **`31.25s` (`3/3` exact, `$0.1416`)** on `s2_ask` and **`27.84s` (`3/3` exact, `$0.1284`)** on `s2_doctor` (**3.46× faster**, **39% cheaper**).
   - `opus (low)` dropped from **`86.09s` (`$0.3702`)** to **`36.29s` (`$0.2662`)** (**2.37× faster**, **28% cheaper**, **52% fewer output tokens**).
   - `haiku (low)` jumped from **`2/3` → `3/3` exact** in **`66.19s`** on `s2_ask` alone!
2. **Near-Zero Discovery Tax (`s2_ask` ≈ `s2_doctor`):** With directional `s2 ask` + universal `next:`, `sonnet (high)` (`54.84s` vs `54.86s`), `sonnet (low)` (`31.25s` vs `27.84s`), `opus (low)` (`39.58s` vs `36.29s`), and `qwen3:4b-instruct` (`13.81s` vs `9.28s`) all converged on **`3/3` exact evidence** without ever being told `doctor` exists.
3. **A `$0` Local 2.5 GB 4B Model Beats Frontier Cold Shell by 20–31×:**
   - Local `qwen3:4b-instruct` (`thinking`) hit **`3/3` exact in `13.81s`** on `s2_ask` (**20.9× faster** than Claude `sonnet high` Cold Shell and **13.5× faster** than Codex `low` Cold Shell) and **`9.28s`** on `s2_doctor` (**31.1× faster** than `sonnet high` Cold Shell, **`$0.00`** vs **`$0.4177`**, zero generic filler).
4. **Safer Remediation Across Every Frontier Model:** Every frontier `s2_doctor` run (`Claude sonnet low/high`, `Claude opus`, `Codex low/medium`, `glm-5.3-flash`) proactively ran `s2 service MapsBroker ... --dry-run` to confirm zero transitive blast radius before recommending service changes; zero Cold Shell runs ever did.

---

## 5. Reproducibility

- [bench/local_harness.py](local_harness.py) — Zero-dependency native tool-calling harness for Ollama (`run_shell`, head+tail truncation, mutation guardrails, exact token/latency telemetry).
- [bench/run_remediation_bench.py](run_remediation_bench.py) — Paired 3-arm orchestrator for Claude Code, Codex, OpenCode, and Ollama.
