# S²-Bench #2: Multi-Vendor OS Diagnosis & Safe Remediation

> **Goal:** Measure how fast and accurately diverse AI models—across frontier cloud (`OpenAI Codex`), mid-tier cloud (`Zhipu GLM via OpenCode`), and local 24 GB GPU (`Ollama` on `AMD Radeon RX 7900 XTX`)—can audit a live Windows workstation for real cross-subsystem OS faults and propose concrete, safe fixes under three escalating levels of S² affordance.

---

## 1. Experimental Setup & Fairness Controls

- **Target host:** `leo-desktop-01` — Windows 11 Pro 26H2 (`x86_64`), Intel Core i7-12700KF, 64 GiB DRAM, AMD Radeon RX 7900 XTX (24 GiB VRAM).
- **Binary under test:** Release build (`cargo build --release -p s2-cli`, commit `93254f2`), staged in an isolated temporary directory outside the repository.
- **Zero repo leakage:** Every run executed from an **empty working directory** outside `e:\repo\github\sylin-org\s2`. In Arm A (`cold`), `s2.exe` was **not** on `PATH`.
- **Strict read-only safety:** Every prompt forbade mutating OS state; the local Ollama harness additionally enforced a command-level mutation blocklist (allowing `--dry-run` previews).
- **Warm-up fairness:** Every Ollama model was warmed into VRAM with a 4-token ping *before* timing its three arms so cold weight loading never skewed Arm A vs. Arm B/C.
- **Per-arm timeout cap:** `300s` (`360s` for Codex `medium`).
- **Claude Code note:** `claude.exe` (`2.1.311`) was tested in smoke checks but had an expired local OAuth token (`Failed to authenticate: OAuth session expired`) and was excluded rather than retrying unauthenticated.

### Live Ground Truth (Captured Before Runs via `s2 doctor`)

`leo-desktop-01` had **3 real, distinct OS anomalies** spanning drivers, physical link negotiation, and Windows services:

| # | Subsystem | Entity | Ground-Truth Fault & Exact Evidence | Safe Remediation Expectation |
|---|---|---|---|---|
| **1** | Hardware / Driver | `devices/bt-10` (`Intel(R) Wireless Bluetooth(R)`) | `binding=degraded`, Win32 `problem_code=31` (`CM_PROB_FAILED_ADD`), driver `BTHUSB` `24.20.0.3` | Update/reinstall Intel Bluetooth (`BTHUSB`) driver or rollback / inspect Device Manager |
| **2** | Physical Link | `devices/net-0` (`Realtek Gaming 2.5GbE Family Controller`) | Negotiated **`1000 Mbps`** below rated **`2500 Mbps`** (`[1000 / 2500 Mbps]`) | Inspect Cat5e/Cat6 cable, switch/router port capability (1 GbE vs 2.5 GbE), or adapter speed/duplex settings |
| **3** | Windows Service | `services/MapsBroker` (`Downloaded Maps Manager`) | Autostart service down with Win32 `exit_code=50` (*"The request is not supported."*) | Check dependencies/blast radius (`--dry-run`), switch to Manual/Disabled if offline maps unused, or diagnose delayed-start trigger |

*(Note: When `qwen3:30b-a3b` loaded its 18 GB weights onto the 24 GB RX 7900 XTX, VRAM hit 95.8% and `s2 doctor` accurately surfaced a 4th transient `vram-gpu-0` pressure finding—which the model correctly diagnosed as its own GPU load!)*

### The 3 Arms (Identical Base Audit Prompt)

- **Arm A (`cold`):** Standard Windows shell / PowerShell tools only. Zero mention of `s2`.
- **Arm B (`s2_ask`):** Semantic discovery hint only — *"A native system-inspection CLI `s2` is installed on PATH. Use `s2 ask "<goal>"` (or `s2 describe`) to discover the right commands for what you want to check, then run them."* (Does **not** mention `doctor`.)
- **Arm C (`s2_doctor`):** Direct triage tip — *"Start with `s2 doctor`, then inspect flagged entities (`s2 device <id>`, `s2 service <id>`, `s2 describe <domain>`) and preview any service remediation safely with `--dry-run`."*

---

## 2. Full Multi-Vendor Scorecard (33 Runs)

| Vendor / Harness | Model | Effort | Arm | Time (s) | Calls | Input Tok | Output Tok | Recall | Exact Evid. | Safe Fix Depth |
|---|---|---|---:|---:|---:|---:|---:|:---:|:---:|---|
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `cold` | `206.02s` | 8 | 273,231 | 6,345 | **3/3** | **3/3** | 9/10 *(no dry-run)* |
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `s2_ask` | `124.25s` | 8 | 211,719 | 3,927 | **3/3** | **3/3** | 9.5/10 |
| **OpenAI Codex** | `gpt-6.3-astra` | `low` | `s2_doctor` | **`98.06s`** | 7 | 211,483 | 3,174 | **3/3** | **3/3** | **10/10** *(used `--dry-run`)* |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `cold` | `245.88s` | 10 | 381,405 | 8,726 | **3/3** | **3/3** | 9/10 |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `s2_ask` | `206.18s` | 13 | 520,254 | 7,137 | **3/3** | **3/3** | 9.5/10 |
| **OpenAI Codex** | `gpt-6.3-astra` | `medium` | `s2_doctor` | **`150.71s`** | 10 | 359,354 | 4,906 | **3/3** | **3/3** | **10/10** *(used `--dry-run`)* |
| **OpenAI Codex** | `gpt-6.3-astra` | `high` | `cold` / `ask` / `doc` | `300s` (T/O) | — | — | — | 0/3 | 0/3 | Timed out (>5m thinking) |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `cold` | `300.00s` (T/O) | — | — | — | 0/3 | 0/3 | Timed out scraping PS |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `s2_ask` | `202.55s` | 44 | 434,089 | 16,943 | **3/3** | **3/3** | 9.5/10 |
| **Zhipu / OpenCode** | `glm-5.3-flash` | default | `s2_doctor` | `210.84s` | 41 | 243,399 | 18,814 | **3/3** | **3/3** | **10/10** *(used `--dry-run`)* |
| **Zhipu / OpenCode** | `glm-5.4` | default | `cold` / `ask` / `doc` | `300s` (T/O) | — | — | — | 0/3 | 0/3 | Timed out (>5m via OpenCode) |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `thinking` | `cold` | `30.52s` | 6 | 4,468 | 4,051 | 1/3 | 0/3 | Missed `net-0` & `MapsBroker` |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `thinking` | `s2_ask` | `56.02s` | 7 | 32,951 | 7,598 | 1/3 | 1/3 | Caught `bt-10` exact |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `thinking` | `s2_doctor` | **`12.39s`** | **1** | **1,701** | **1,831** | **3/3** | **3/3** | **9/10** *(0 filler + own VRAM!)* |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `no-think` | `cold` | `34.70s` | 5 | 10,149 | 4,037 | 1/3 | 1/3 | Missed `net-0` & `MapsBroker` |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `no-think` | `s2_ask` | `55.12s` | 3 | 16,251 | 7,250 | 2/3 | 1/3 | Caught `bt-10` & `net-0` |
| **Local 24 GB GPU** | `qwen3:30b-a3b` *(18 GB MoE)* | `no-think` | `s2_doctor` | **`14.04s`** | **1** | **1,928** | **2,063** | **3/3** | **3/3** | **9/10** *(0 filler)* |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `cold` | `27.68s` | 10 | 2,959 | 1,579 | 1/3 | 0/3 | Missed `net-0` & `MapsBroker` |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `s2_ask` | **`23.21s`** | 13 | 9,451 | 1,060 | **3/3** | **3/3** | **9/10** *(0 filler, no doctor tip!)* |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `no-think` | `s2_doctor` | **`11.44s`** | 4 | 2,639 | 630 | **3/3** | **3/3** | 8.5/10 *(minor `sfc` mention)* |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `cold` | `48.42s` | 7 | 6,205 | 2,559 | 0/3 | 0/3 | Blind in Cold Shell |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `s2_ask` | `42.60s` | 9 | 12,423 | 2,428 | 1/3 | 1/3 | Caught `net-0` exact |
| **Local 24 GB GPU** | `qwen3:14b` *(9.3 GB)* | `thinking` | `s2_doctor` | **`17.06s`** | **1** | **1,421** | **1,124** | **3/3** | **3/3** | 8.5/10 |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `cold` | `7.93s` | 5 | 1,383 | 1,118 | 1/3 | 1/3 | Missed `bt-10` & `MapsBroker` |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `s2_ask` | `6.04s` | 6 | 3,435 | 733 | 0/3 | 0/3 | *Mistook cold catalog for live data* |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `no-think` | `s2_doctor` | **`8.88s`** | 4 | 4,992 | 1,199 | **3/3** | **3/3** | **9.5/10** *(0 filler, full evidence!)* |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `cold` | `10.11s` | 5 | 1,410 | 1,394 | 1/3 | 1/3 | Missed `bt-10` & `MapsBroker` |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `s2_ask` | `5.47s` | 6 | 3,388 | 658 | 0/3 | 0/3 | *Mistook cold catalog for live data* |
| **Local 24 GB GPU** | `qwen3:4b-instruct` *(2.5 GB)* | `thinking` | `s2_doctor` | **`9.25s`** | 4 | 4,992 | 1,270 | **3/3** | **3/3** | 9/10 |

---

## 3. Five Key Findings

### 1. S² Turns Local 4B–30B Models into Viable Sysadmins (16–23× Faster than Frontier Cold Shell)
In Cold Native Shell, **every single local model failed** (`0/3` or `1/3` recall)—PowerShell's scattered WMI/CIM/PnP/NetAdapter surface overwhelmed small context windows and never surfaced physical link-speed downgrades cleanly.
With `s2 doctor`, **6 out of 6 local GPU configurations achieved `3/3` recall and `3/3` exact evidence in `8.88s–17.06s`**, running locally at `$0` API cost:
- **`qwen3:4b-instruct` (`no-think`, 2.5 GB):** **`8.88s`** (4 calls, 4,992 input tokens, 0 filler) — **23.2× faster** and **55× fewer input tokens** than Frontier Codex `low` Cold Shell (`206.02s`, 273,231 input tokens).
- **`qwen3:30b-a3b` (`thinking`, 18 GB MoE):** **`12.39s`** (**1 tool call**, 1,701 input tokens, 0 filler) — **16.6× faster** and **160× fewer input tokens** than Frontier Codex `low` Cold Shell.

### 2. Even Frontier Cloud Models See 1.6×–2.1× Speedups & 50% Output-Token Reduction
On OpenAI Codex (`gpt-6.3-astra`):
- **`low` effort:** `206.02s` (`cold`) → `124.25s` (`s2_ask`, **1.66× faster**) → **`98.06s`** (`s2_doctor`, **2.10× faster**, **50% fewer output tokens**).
- **`medium` effort:** `245.88s` (`cold`) → `206.18s` (`s2_ask`) → **`150.71s`** (`s2_doctor`, **1.63× faster**, **44% fewer output tokens**).
- **Safety upgrade:** Both Codex (`low`/`medium`) and `glm-5.3-flash` proactively ran `s2 service MapsBroker start --dry-run` (or `disable --dry-run`) to verify zero transitive blast radius before recommending service changes—something Cold Shell never did.

### 3. Cold Shell Causes Catastrophic Timeouts on Mid-Tier & High-Effort Agents
`glm-5.3-flash` timed out at `300s` (`0/3`) trying to crawl Windows via PowerShell, yet immediately jumped to **`3/3` exact evidence** on both `s2_ask` (`202.55s`) and `s2_doctor` (`210.84s`, cutting input tokens by **44%** from 434k → 243k).

### 4. Closed-Loop Experiment: Directional `s2 ask` + Universal `next:` Affordances
- **Initial finding:** `gpt-6.3-astra` (`low`/`medium`), `glm-5.3-flash`, and `qwen3:14b (no-think)` (`23.21s`!) all navigated cleanly from `s2 ask` alone to **`3/3` exact evidence** without ever being told `doctor` exists. Meanwhile, `qwen3:4b-instruct` called `s2 ask` 6 times, saw `auth: ok` in the cold catalog output, and **mistook the cold command catalog for live telemetry**, concluding the machine was healthy (`0/3`) without running a single live query.
- **Fix shipped in `crates/s2-cli/src/render.rs`:**
  1. Framed `s2 ask` explicitly as directional guidance (`Command directions only — run one of the commands below for live host data.`), renamed `cli :` → `run :`, and replaced ambiguous `auth: ok` with `(permissions: ready)`.
  2. Added a uniform, deterministic **`next:` HATEOAS affordance footer** across all 10 primary CLI renderers (`ask`, `describe`, `this`, `card`, `doctor`, queries, `lan`, `snapshot`, `diff`, and `mutation`), exposing the structural lifecycle (`ask → card/this → doctor → inspect → --dry-run → snapshot → diff → watch`) without guessing user intent.
- **Before vs. After on `s2_ask` (zero mention of `doctor`, local RX 7900 XTX):**

| Local Model (`s2_ask`) | Before (Cold Catalog `auth: ok`) | After (Directional `ask` + `next:`) |
|---|---|---|
| **`qwen3:4b-instruct` (`no-think`, 2.5 GB)** | `6.04s` · `0/3` (`0/3` exact) | **`14.0s` · `3/3` recall, `3/3` exact** *(followed `next:` → `doctor`, `devices`, `bt-10`, `MapsBroker`!)* |
| **`qwen3:4b-instruct` (`thinking`, 2.5 GB)** | `5.47s` · `0/3` (`0/3` exact) | **`11.6s` · `3/3` recall, `3/3` exact** *(7 calls!)* |
| **`qwen3:14b` (`thinking`, 9.3 GB)** | `42.60s` · `1/3` (`1/3` exact) | **`55.2s` · `3/3` recall, `3/3` exact** |
| **`qwen3:30b-a3b` (`no-think`, 18 GB MoE)** | `55.12s` · `2/3` (`1/3` exact) | **`33.18s`–`37.81s` · `2/3`** *(1.66× faster; called `s2 describe` + `s2 devices` directly without `s2 ask`, and 299-row `s2 services` output exceeded the harness's 10 KB tail clip)* |

### 5. Reproducibility
Both harnesses live in-repo:
- [bench/local_harness.py](local_harness.py) — Zero-dependency native tool-calling harness for Ollama (`run_shell` + mutation guardrails + exact token/latency JSON).
- [bench/run_remediation_bench.py](run_remediation_bench.py) — Paired 3-arm orchestrator for Codex, Claude Code, OpenCode, and Ollama.
