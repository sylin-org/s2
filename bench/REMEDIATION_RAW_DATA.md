# S²-Bench #2 — Raw Dataset & Executed Command Traces

> Machine-readable companion: [data/remediation_bench_raw.json](data/remediation_bench_raw.json) · Visual scorecard: [REMEDIATION_RESULTS.md](REMEDIATION_RESULTS.md)

- **Host:** `leo-desktop-01` (Windows 11 Pro 26H2 `x86_64`, Intel Core i7-12700KF, 64 GiB DRAM, AMD Radeon RX 7900 XTX 24 GiB VRAM)
- **Total valid recorded runs:** `77` across Round 1 baseline (`93254f2`), directional `s2 ask` ablation, and Round 2 universal `next:` (`4217e05`)
- **Ground-truth anomalies (`s2 doctor`):**
  1. `devices/bt-10` — `Intel(R) Wireless Bluetooth(R)`: `DEVICE_DRIVER_HEALTHY`, Win32 `problem_code=31` (`CM_PROB_FAILED_ADD`), driver `BTHUSB` `24.20.0.3`
  2. `devices/net-0` — `Realtek Gaming 2.5GbE Family Controller`: `DEVICE_LINK_FULL_SPEED`, negotiated `1000 Mbps` below rated `2500 Mbps`
  3. `services/MapsBroker` — `Downloaded Maps Manager`: `SERVICE_NOT_CRASHED`, autostart service down with `exit_code=50`

## Round 1 (Baseline — commit 93254f2) (`33` runs)

| Vendor | Model | Effort | Arm | Time (s) | Calls | In Tok | Out Tok | Cost (USD) | Recall | Exact | BT | NET | Maps | Dry-Run | Filler |
|---|---|---|---:|---:|---:|---:|---:|---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| codex | `gpt-6.3-astra` | `high` | `cold` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| codex | `gpt-6.3-astra` | `high` | `s2_ask` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| codex | `gpt-6.3-astra` | `high` | `s2_doctor` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| openai-codex | `gpt-6.3-astra` | `low` | `cold` | `206.02s` | 8 | 273,231 | 6,345 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `low` | `s2_ask` | `124.25s` | 8 | 211,719 | 3,927 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `low` | `s2_doctor` | `98.06s` | 7 | 211,483 | 3,174 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `cold` | `245.88s` | 10 | 381,405 | 8,726 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `s2_ask` | `206.18s` | 13 | 520,254 | 7,137 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `s2_doctor` | `150.71s` | 10 | 359,354 | 4,906 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `cold` | `48.42s` | 7 | 6,205 | 2,559 | — | **0/3** | 0/3 | · | · | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `s2_ask` | `42.60s` | 9 | 12,423 | 2,428 | — | **1/3** | 1/3 | · | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `s2_doctor` | `17.06s` | 1 | 1,421 | 1,124 | — | **3/3** | 3/3 | Y | Y | Y | · | Y |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `cold` | `27.68s` | 10 | 2,959 | 1,579 | — | **1/3** | 0/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `s2_ask` | `23.21s` | 13 | 9,451 | 1,060 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `s2_doctor` | `11.44s` | 4 | 2,639 | 630 | — | **3/3** | 3/3 | Y | Y | Y | · | Y |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `cold` | `30.52s` | 6 | 4,468 | 4,051 | — | **1/3** | 0/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `s2_ask` | `56.02s` | 7 | 32,951 | 7,598 | — | **1/3** | 1/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `s2_doctor` | `12.39s` | 1 | 1,701 | 1,831 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `cold` | `34.70s` | 5 | 10,149 | 4,037 | — | **1/3** | 1/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `s2_ask` | `55.12s` | 3 | 16,251 | 7,250 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `s2_doctor` | `14.04s` | 1 | 1,928 | 2,063 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `cold` | `10.11s` | 5 | 1,410 | 1,394 | — | **1/3** | 1/3 | · | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `s2_ask` | `5.47s` | 6 | 3,388 | 658 | — | **0/3** | 0/3 | · | · | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `s2_doctor` | `9.25s` | 4 | 4,992 | 1,270 | — | **3/3** | 3/3 | Y | Y | Y | · | Y |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `cold` | `7.93s` | 5 | 1,383 | 1,118 | — | **1/3** | 1/3 | · | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `s2_ask` | `6.04s` | 6 | 3,435 | 733 | — | **0/3** | 0/3 | · | · | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `s2_doctor` | `8.88s` | 4 | 4,992 | 1,199 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `cold` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| zhipu-opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `s2_ask` | `202.55s` | 44 | 434,089 | 16,943 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| zhipu-opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `s2_doctor` | `210.84s` | 41 | 243,399 | 18,814 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |
| opencode | `zai-coding-plan/glm-5.4` | `default` | `cold` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| opencode | `zai-coding-plan/glm-5.4` | `default` | `s2_ask` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| opencode | `zai-coding-plan/glm-5.4` | `default` | `s2_doctor` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |

## Ablation (Directional s2 ask banner) (`5` runs)

| Vendor | Model | Effort | Arm | Time (s) | Calls | In Tok | Out Tok | Cost (USD) | Recall | Exact | BT | NET | Maps | Dry-Run | Filler |
|---|---|---|---:|---:|---:|---:|---:|---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| local-ollama-7900xtx | `qwen3:14b` | `default` | `s2_ask` | `55.20s` | 13 | 12,123 | 3,026 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `s2_ask` | `31.51s` | 3 | 11,955 | 4,255 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `s2_ask` | `37.81s` | 3 | 13,091 | 5,091 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `s2_ask` | `11.60s` | 7 | 7,545 | 1,435 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `s2_ask` | `14.00s` | 11 | 9,243 | 1,469 | — | **3/3** | 3/3 | Y | Y | Y | · | · |

## Round 2 (Directional s2 ask + Universal next: — commit 4217e05) (`39` runs)

| Vendor | Model | Effort | Arm | Time (s) | Calls | In Tok | Out Tok | Cost (USD) | Recall | Exact | BT | NET | Maps | Dry-Run | Filler |
|---|---|---|---:|---:|---:|---:|---:|---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| anthropic-claude | `haiku` | `low` | `cold` | `85.14s` | 10 | 186,608 | 16,095 | `$0.0175` | **2/3** | 2/3 | Y | Y | · | · | · |
| anthropic-claude | `haiku` | `low` | `s2_ask` | `66.19s` | 8 | 372,353 | 10,673 | `$0.0167` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `haiku` | `low` | `s2_doctor` | `90.93s` | 9 | 305,248 | 10,200 | `$0.0144` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `opus` | `low` | `cold` | `86.09s` | 3 | 158,270 | 6,178 | `$0.3702` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `opus` | `low` | `s2_ask` | `39.58s` | 4 | 199,129 | 3,117 | `$0.3109` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `opus` | `low` | `s2_doctor` | `36.29s` | 4 | 185,760 | 2,979 | `$0.2662` | **3/3** | 3/3 | Y | Y | Y | Y | · |
| anthropic-claude | `sonnet` | `high` | `cold` | `288.54s` | 17 | 302,323 | 22,083 | `$0.4177` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `sonnet` | `high` | `s2_ask` | `54.84s` | 8 | 258,829 | 6,019 | `$0.2137` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `sonnet` | `high` | `s2_doctor` | `54.86s` | 6 | 250,267 | 5,918 | `$0.2038` | **3/3** | 3/3 | Y | Y | Y | Y | · |
| anthropic-claude | `sonnet` | `low` | `cold` | `96.40s` | 5 | 164,259 | 7,617 | `$0.2097` | **2/3** | 2/3 | Y | Y | · | · | · |
| anthropic-claude | `sonnet` | `low` | `s2_ask` | `31.25s` | 4 | 190,657 | 2,771 | `$0.1416` | **3/3** | 3/3 | Y | Y | Y | · | · |
| anthropic-claude | `sonnet` | `low` | `s2_doctor` | `27.84s` | 4 | 185,380 | 2,394 | `$0.1284` | **3/3** | 3/3 | Y | Y | Y | Y | · |
| openai-codex | `gpt-6.3-astra` | `low` | `cold` | `185.97s` | 8 | 225,100 | 6,556 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `low` | `s2_ask` | `135.17s` | 8 | 279,020 | 4,235 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `low` | `s2_doctor` | `88.07s` | 8 | 214,267 | 2,727 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `cold` | `230.59s` | 15 | 387,177 | 8,328 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `s2_ask` | `197.99s` | 12 | 449,881 | 6,335 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| openai-codex | `gpt-6.3-astra` | `medium` | `s2_doctor` | `137.64s` | 9 | 326,255 | 4,408 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `cold` | `44.99s` | 6 | 6,873 | 2,346 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `s2_ask` | `107.27s` | 6 | 41,032 | 6,452 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `default` | `s2_doctor` | `20.66s` | 1 | 1,444 | 1,377 | — | **3/3** | 3/3 | Y | Y | Y | · | Y |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `cold` | `27.71s` | 10 | 2,959 | 1,615 | — | **1/3** | 1/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `s2_ask` | `22.72s` | 13 | 10,082 | 1,042 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:14b` | `no-think` | `s2_doctor` | `11.74s` | 4 | 5,139 | 656 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `cold` | `157.36s` | 4 | 3,930 | 4,225 | — | **1/3** | 0/3 | Y | · | · | · | · |
| ollama | `qwen3:30b-a3b` | `default` | `s2_ask` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `default` | `s2_doctor` | `79.41s` | 1 | 2,775 | 3,146 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `cold` | `162.80s` | 5 | 4,421 | 4,340 | — | **1/3** | 0/3 | Y | · | · | · | · |
| ollama | `qwen3:30b-a3b` | `no-think` | `s2_ask` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| local-ollama-7900xtx | `qwen3:30b-a3b` | `no-think` | `s2_doctor` | `196.23s` | 2 | 5,383 | 5,357 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `cold` | `10.83s` | 5 | 2,512 | 1,525 | — | **1/3** | 0/3 | Y | · | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `s2_ask` | `13.81s` | 10 | 19,860 | 1,595 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `default` | `s2_doctor` | `9.28s` | 4 | 5,204 | 1,262 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `cold` | `12.41s` | 5 | 2,101 | 1,612 | — | **2/3** | 1/3 | Y | Y | · | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `s2_ask` | `14.18s` | 12 | 30,592 | 1,469 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| local-ollama-7900xtx | `qwen3:4b-instruct` | `no-think` | `s2_doctor` | `9.84s` | 4 | 5,204 | 1,333 | — | **3/3** | 3/3 | Y | Y | Y | · | · |
| opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `cold` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `s2_ask` | `300.00s` (T/O) | 0 | 0 | 0 | — | **0/3** | 0/3 | · | · | · | · | · |
| zhipu-opencode | `zai-coding-plan/glm-5.3-flash` | `default` | `s2_doctor` | `228.94s` | 38 | 368,367 | 21,179 | — | **3/3** | 3/3 | Y | Y | Y | Y | · |

## Representative Executed Command Traces (Round 2 — Commit `4217e05`)

### `haiku` (low) — `cold` · `85.14s` · 10 calls · `2/3` exact=2/3 · `$0.0175`

```text
 1. Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber,LastBootUpTime | Format-List; Get-CimInstance Win32_ComputerSystem | Select-Object Manufacturer,Model,TotalPhysicalMemory | Format-List; G ...
 2. Get-NetAdapter | Select-Object Name,InterfaceDescription,Status,LinkSpeed,MediaConnectionState,DriverVersion,DriverDate | Format-Table -AutoSize | Out-String -Width 300; "--- Advanced adapter info ---"; Get-CimInstance W ...
 3. Get-PhysicalDisk | Select-Object FriendlyName,MediaType,BusType,HealthStatus,OperationalStatus,Size | Format-Table -AutoSize | Out-String -Width 300; "--- Reliability ---"; Get-PhysicalDisk | Get-StorageReliabilityCounte ...
 4. Get-CimInstance Win32_PhysicalMemory | Select-Object BankLabel,DeviceLocator,Capacity,Speed,ConfiguredClockSpeed,Manufacturer,PartNumber | Format-Table -AutoSize | Out-String -Width 300; "--- Video ---"; Get-CimInstance  ...
 5. "--- Listening TCP (non-loopback) ---"; Get-NetTCPConnection -State Listen | Where-Object { $_.LocalAddress -notin '127.0.0.1','::1' } | Select-Object LocalAddress,LocalPort,OwningProcess,@{n='Proc';e={(Get-Process -Id $ ...
 6. "--- Stopped auto-start services (non-trigger) ---"; Get-CimInstance Win32_Service -Filter "StartMode='Auto' AND State<>'Running'" | Select-Object Name,DisplayName,State,ExitCode | Format-Table -AutoSize | Out-String -Wi ...
 7. $p = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent(); "IsAdmin: $($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))"; "--- Realtek speed/duplex & EEE ---"; Get-N ...
 8. "--- Schannel sample ---"; Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Schannel';Id=36874,36884,36882,36883,36876} -MaxEvents 4 -ErrorAction SilentlyContinue | Select-Object TimeCreated,Id,Message | Fo ...
 9. "--- Intel BT driver & device details ---"; Get-PnpDevice -InstanceId 'USB\VID_8087&PID_0026*' -ErrorAction SilentlyContinue | Select-Object Status,Class,FriendlyName,Problem | Format-List | Out-String; Get-CimInstance W ...
10. "--- WHEA / BugCheck (all time, last 5) ---"; Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger','Microsoft-Windows-WER-SystemErrorReporting','Microsoft-Windows-Kernel-Power'} - ...
```

### `haiku` (low) — `s2_ask` · `66.19s` · 8 calls · `3/3` exact=3/3 · `$0.0167`

```text
 1. s2 describe 2>&1 | head -200
 2. for d in this doctor devices storage memory services sockets metrics; do echo "=== $d"; s2 $d 2>&1 | head -150; done
 3. cd /c/Users/Leo/.claude/projects/C--Users-Leo--gemini-antigravity-brain-c60c4657-ec62-44d7-9e82-61bbfac24f6b-scratch-empty-cwd/c247bdc3-16f6-41a8-907a-cfe6b08bdb15/tool-results/ && grep -n "^=== \|ATTENTION\|WARNING\|CRI ...
 4. cd /c/Users/Leo/.claude/projects/C--Users-Leo--gemini-antigravity-brain-c60c4657-ec62-44d7-9e82-61bbfac24f6b-scratch-empty-cwd/c247bdc3-16f6-41a8-907a-cfe6b08bdb15/tool-results/ && sed -n '49,166p' bounr7993.txt | cut -c ...
 5. Get-NetAdapter | Select-Object Name,InterfaceDescription,Status,LinkSpeed,MediaConnectionState,DriverVersion,DriverDate | Format-Table -AutoSize | Out-String -Width 250 Get-NetAdapterAdvancedProperty -Name "*" -DisplayNa ...
 6. $since=(Get-Date).AddDays(-7) Get-WinEvent -FilterHashtable @{LogName='System';Level=1,2,3;StartTime=$since} -ErrorAction SilentlyContinue | Group-Object ProviderName,Id | Sort-Object Count -Descending | Select-Object -F ...
 7. $since=(Get-Date).AddDays(-7) Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger';StartTime=$since} -ErrorAction SilentlyContinue | Measure-Object | Select-Object -ExpandProperty ...
 8. Get-PhysicalDisk | Select-Object FriendlyName,MediaType,BusType,HealthStatus,OperationalStatus,Size | Format-Table -AutoSize | Out-String -Width 250 Get-PhysicalDisk | Get-StorageReliabilityCounter -ErrorAction SilentlyC ...
```

### `haiku` (low) — `s2_doctor` · `90.93s` · 9 calls · `3/3` exact=3/3 · `$0.0144`

```text
 1. s2 doctor 2>&1 | head -c 20000
 2. s2 memory vram-gpu-0 2>&1; echo ---; s2 device bt-10 2>&1; echo ---; s2 device net-0 2>&1; echo ---; s2 devices where bus.bottlenecked 2>&1; echo ---; s2 service MapsBroker 2>&1
 3. s2 --help 2>&1 | head -60; echo ---; s2 describe storage 2>&1 | head -80; echo ---; s2 describe sockets 2>&1 | head -80
 4. s2 storage 2>&1; echo ---; s2 sockets where state=listen and exposure ne loopback orderby port asc 2>&1 | head -80; echo ---; s2 services where status=down and start_mode=auto 2>&1 | head -40; echo ---; s2 processes orde ...
 5. Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -or $_.InterfaceDescription -match 'Realtek|Gaming' } | Select-Object Name, InterfaceDescription, Status, LinkSpeed, DriverVersion, DriverDate | Format-List; Get-NetAdap ...
 6. s2 processes where id in 20176,27292,35444 select id,name,binary_path,parent_pid 2>&1 | head -30; echo ---; s2 device bt-10 2>&1 | head -3 >/dev/null; s2 devices where class=bluetooth select id,name,binding,problem_code, ...
 7. Get-Process -Id 20176,27292,35444 -ErrorAction SilentlyContinue | Select-Object Id,ProcessName,Path | Format-Table -AutoSize; Get-NetTCPConnection -State Listen -LocalAddress 0.0.0.0 -ErrorAction SilentlyContinue | Where ...
 8. Get-NetConnectionProfile | Select-Object Name, NetworkCategory, InterfaceAlias | Format-Table -AutoSize; Get-NetFirewallProfile | Select-Object Name, Enabled, DefaultInboundAction | Format-Table -AutoSize; Get-NetFirewal ...
 9. Get-Service MpsSvc, mpssvc -ErrorAction SilentlyContinue | Select-Object Name, Status, StartType | Format-Table -AutoSize; Get-NetFirewallProfile -PolicyStore ActiveStore | Select-Object Name, Enabled | Format-Table -Aut ...
```

### `opus` (low) — `cold` · `86.09s` · 3 calls · `3/3` exact=3/3 · `$0.3702`

```text
 1. "== PNP problems"; Get-PnpDevice | ? {$_.Status -ne 'OK' -and $_.Present} | ft -auto Status,Class,FriendlyName,InstanceId | Out-String -Width 250 "== Problem codes"; Get-CimInstance Win32_PnPEntity | ? {$_.ConfigManagerE ...
 2. Get-PnpDeviceProperty -InstanceId 'USB\VID_8087&PID_0026\5&2CF64626&0&14' DEVPKEY_Device_ProblemCode,DEVPKEY_Device_ProblemStatus,DEVPKEY_Device_DriverVersion -EA 0 | ft KeyName,Data -auto | Out-String "== Eth adv"; Get- ...
 3. Get-PnpDevice -PresentOnly | ? {$_.InstanceId -like 'PCI\*'} | % { $loc=(Get-PnpDeviceProperty -InstanceId $_.InstanceId DEVPKEY_Device_LocationInfo -EA 0).Data; $par=(Get-PnpDeviceProperty -InstanceId $_.InstanceId DEVP ...
```

### `opus` (low) — `s2_ask` · `39.58s` · 4 calls · `3/3` exact=3/3 · `$0.3109`

```text
 1. s2 describe; s2 ask "audit hardware, drivers, link speed, services, storage, memory, network exposure issues"
 2. s2 doctor; s2 this; s2 services where autostart and status=down select id,display_name,exit_code,crashed,description; s2 services where status=up and exposure=wildcard orderby working_set_mb desc
 3. s2 device bt-10; s2 devices where bus.bottlenecked; s2 memory vram-gpu-0; s2 storage; s2 sockets where exposure=wildcard; s2 service MapsBroker
 4. Get-Process -Id 20176,27292 -ErrorAction SilentlyContinue | Select Id,Name,Path,Company,Description | Format-List; Get-NetFirewallProfile | Select Name,Enabled,DefaultInboundAction; Get-NetConnectionProfile | Select Name ...
```

### `opus` (low) — `s2_doctor` · `36.29s` · 4 calls · `3/3` exact=3/3 · `$0.2662`

```text
 1. s2 doctor 2>&1 | Out-String -Width 300
 2. s2 device bt-10 2>&1 | Out-String -Width 300; s2 device net-0 2>&1 | Out-String -Width 300; s2 service MapsBroker 2>&1 | Out-String -Width 300; s2 memory vram-gpu-0 2>&1 | Out-String -Width 300; s2 describe sockets 2>&1  ...
 3. s2 sockets where state=listen and exposure ne loopback orderby port asc 2>&1 | Out-String -Width 300; s2 service MapsBroker --help 2>&1 | Out-String -Width 300
 4. s2 service MapsBroker restart --dry-run 2>&1 | Out-String -Width 300; Get-Process -Id 20176,35444 -ErrorAction SilentlyContinue | Select Id,Path,Company | Format-List | Out-String; Get-NetFirewallProfile | Select Name,En ...
```

### `sonnet` (high) — `cold` · `288.54s` · 17 calls · `3/3` exact=3/3 · `$0.4177`

```text
 1. Get-CimInstance Win32_PnPEntity | Where-Object { $_.ConfigManagerErrorCode -ne 0 } | Select-Object Name,PNPClass,DeviceID,ConfigManagerErrorCode,Status | Format-List; "---OS/CPU/BIOS---"; Get-CimInstance Win32_OperatingS ...
 2. Get-PhysicalDisk | Select FriendlyName,MediaType,BusType,HealthStatus,OperationalStatus,Size,Usage | ft -auto; Get-Disk | Select Number,FriendlyName,PartitionStyle,HealthStatus,OperationalStatus,IsOffline,IsReadOnly | ft ...
 3. Get-NetAdapter -Physical | Select Name,InterfaceDescription,Status,LinkSpeed,MediaConnectionState,FullDuplex,DriverVersion,DriverDate | ft -auto -Wrap; Get-NetAdapterAdvancedProperty -ErrorAction SilentlyContinue | Where ...
 4. Get-CimInstance Win32_PhysicalMemory | Select BankLabel,Manufacturer,PartNumber,@{n='GB';e={$_.Capacity/1GB}},Speed,ConfiguredClockSpeed,ConfiguredVoltage | ft -auto; Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory ...
 5. Get-CimInstance Win32_Service | Where { $_.StartMode -eq 'Auto' -and $_.State -ne 'Running' } | Select Name,DisplayName,State,StartMode,ExitCode | ft -auto -Wrap; "--- failed/exit codes ---"; Get-CimInstance Win32_Servic ...
 6. Get-NetTCPConnection -State Listen | Sort LocalPort | ForEach-Object { $p=Get-Process -Id $_.OwningProcess -ErrorAction SilentlyContinue; [pscustomobject]@{Addr=$_.LocalAddress;Port=$_.LocalPort;PID=$_.OwningProcess;Proc ...
 7. Get-NetConnectionProfile | Select Name,InterfaceAlias,NetworkCategory,IPv4Connectivity | ft -auto; "--- Firewall rules enabled inbound allow (non-core) count ---"; (Get-NetFirewallRule -Enabled True -Direction Inbound -A ...
 8. $props='DEVPKEY_PciDevice_CurrentLinkSpeed','DEVPKEY_PciDevice_CurrentLinkWidth','DEVPKEY_PciDevice_MaxLinkSpeed','DEVPKEY_PciDevice_MaxLinkWidth'; Get-PnpDevice -Class Net,Display,SCSIAdapter,HDC,'System' -Status OK -Er ...
 9. $since=(Get-Date).AddDays(-14); Get-WinEvent -FilterHashtable @{LogName='System';Level=1,2;StartTime=$since} -ErrorAction SilentlyContinue | Group-Object ProviderName,Id | Sort Count -desc | Select -First 20 Count,@{n='P ...
10. $since=(Get-Date).AddDays(-30); Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='disk','Disk','stornvme','Ntfs','volmgr','nvme','storahci','Microsoft-Windows-WHEA-Logger','Microsoft-Windows-Kernel-Power','M ...
11. Get-NetFirewallProfile | Select Name,Enabled,DefaultInboundAction,DefaultOutboundAction,AllowInboundRules | ft -auto; "--- Firewall policy registry ---"; foreach($p in 'StandardProfile','PublicProfile','DomainProfile'){  ...
12. "--- OLLAMA_HOST scopes ---"; "Machine=[" + [Environment]::GetEnvironmentVariable('OLLAMA_HOST','Machine') + "] User=[" + [Environment]::GetEnvironmentVariable('OLLAMA_HOST','User') + "]"; "--- Koi service ---"; Get-CimI ...
13. $since=(Get-Date).AddDays(-30); "--- WHEA 17 detail ---"; Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger';StartTime=$since} -ErrorAction SilentlyContinue | Select -First 4 Ti ...
14. "--- VSS ---"; vssadmin list shadowstorage 2>&1 | Out-String; "--- Bluetooth device ---"; Get-PnpDevice -InstanceId 'USB\VID_8087&PID_0026*' | Select Status,Class,FriendlyName,InstanceId,Problem,ProblemDescription | fl;  ...
15. "--- Devices under PCH root port 1C.2 (location paths containing PCI(1C02)) ---"; Get-PnpDevice -PresentOnly | ForEach-Object { $lp=(Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_LocationPaths - ...
16. "--- Koi ---"; Get-Service | Where { $_.DisplayName -match 'Koi' -or $_.Name -match 'koi' } | Select Name,DisplayName,Status,StartType | ft -auto; $k=Get-CimInstance Win32_Service | Where { $_.DisplayName -like '*Koi*' } ...
17. "--- Koi via registry/sc ---"; Get-ChildItem HKLM:\SYSTEM\CurrentControlSet\Services | Where { $_.PSChildName -match 'koi' } | ForEach-Object { $p=Get-ItemProperty $_.PSPath; [pscustomobject]@{Name=$_.PSChildName;Display ...
```

### `sonnet` (high) — `s2_ask` · `54.84s` · 8 calls · `3/3` exact=3/3 · `$0.2137`

```text
 1. s2 describe 2>&1 | head -100
 2. cd /tmp; for c in "this" "doctor" "memory" "storage" "metrics"; do echo "=== $c"; s2 $c 2>&1 | head -80; done
 3. cd /tmp; s2 describe devices 2>&1 | head -60; s2 describe sockets 2>&1 | head -40; s2 describe services 2>&1 | head -50
 4. cd /tmp; s2 device bt-10 2>&1; s2 device net-0 2>&1; echo ====; s2 devices where binding=degraded or bus.bottlenecked select id,name,class,port.connector,link_detail,problem_code,problem_reason,driver_service,driver_vers ...
 5. cd /tmp; s2 sockets where state=listen and exposure ne loopback orderby port asc 2>&1; echo ===; s2 services where crashed or (autostart and status=down) select id,display_name,start_mode,status,exit_code,exit_code_meani ...
 6. cd /tmp; s2 sockets where state=listen and exposure ne loopback orderby port asc take 100 2>&1; echo ===; s2 services where autostart and status=down select id,display_name,start_mode,status,exit_code,exit_code_meaning,c ...
 7. cd /tmp; s2 devices where class=storage or class=usb select id,name,parent_id,link_detail,bus.speed_mbps,bus.max_mbps,bus.bottlenecked,binding 2>&1 | head -40; echo ===; s2 processes where name=koi.exe or name=ollama.exe ...
 8. Get-NetFirewallProfile | Select Name,Enabled,DefaultInboundAction | Format-Table -AutoSize; Get-NetConnectionProfile | Select Name,InterfaceAlias,NetworkCategory | Format-Table -AutoSize; Get-NetAdapter | Select Name,Int ...
```

### `sonnet` (high) — `s2_doctor` · `54.86s` · 6 calls · `3/3` exact=3/3 · `$0.2038`

```text
 1. s2 doctor
 2. s2 memory vram-gpu-0; echo ----; s2 device bt-10; echo ----; s2 device net-0; echo ----; s2 devices where bus.bottlenecked; echo ----; s2 service MapsBroker; echo ----; s2 service MapsBroker --help
 3. s2 describe services; echo ----; s2 service MapsBroker --dry-run; echo ----; s2 describe devices; echo ----; s2 device usb-6
 4. s2 describe sockets; echo ----; s2 describe storage; echo ----; s2 describe memory
 5. s2 service MapsBroker start --dry-run; echo ----; s2 service MapsBroker disable --dry-run; echo ----; s2 services having dependencies where service_id=MapsBroker; echo ----; s2 sockets where state=listen and exposure ne  ...
 6. Get-NetFirewallProfile | Select Name,Enabled,DefaultInboundAction | Format-Table -Auto; Get-NetConnectionProfile | Select InterfaceAlias,NetworkCategory | Format-Table -Auto; Get-Process -Id 20176,27292,35444 -ErrorActio ...
```

### `sonnet` (low) — `cold` · `96.40s` · 5 calls · `2/3` exact=2/3 · `$0.2097`

```text
 1. Write-Output "== Problem devices =="; Get-PnpDevice -PresentOnly | Where-Object { $_.Status -ne 'OK' -and $_.Status -ne 'Unknown' } | Select Class,FriendlyName,Status,Problem,InstanceId | Format-List Get-CimInstance Win3 ...
 2. Write-Output "== NICs =="; Get-NetAdapter | Select Name,InterfaceDescription,Status,LinkSpeed,MediaConnectionState | Format-Table -auto Get-NetAdapterAdvancedProperty -ErrorAction SilentlyContinue | Where-Object DisplayN ...
 3. $s=(Get-Date).AddDays(-7) Write-Output "== Critical/Error System events by provider/id (7d) ==" Get-WinEvent -FilterHashtable @{LogName='System';Level=1,2;StartTime=$s} -EA SilentlyContinue | Group ProviderName,Id | Sort ...
 4. $s=(Get-Date).AddDays(-7) Write-Output "== PCIe link (current vs max) ==" Get-PnpDevice -PresentOnly -Class Display,SCSIAdapter,Net,HDC,'Media' -EA SilentlyContinue | ForEach-Object {  $p=Get-PnpDeviceProperty -InstanceI ...
 5. Write-Output "WHEA 30d count:"; (Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger';StartTime=(Get-Date).AddDays(-30)} -EA SilentlyContinue | Measure).Count Write-Output "== Roo ...
```

### `sonnet` (low) — `s2_ask` · `31.25s` · 4 calls · `3/3` exact=3/3 · `$0.1416`

```text
 1. s2 describe 2>&1 | head -60
 2. for c in "this" "doctor" "memory" "storage" "devices where problem != 0" "metrics"; do echo "=== $c"; s2 $c 2>&1 | head -50; done
 3. s2 device bt-10 2>&1|head -30; s2 device net-0 2>&1|head -30; s2 devices where bus.bottlenecked 2>&1|head; s2 devices where problem_code != 0 2>&1|head -20; s2 service MapsBroker 2>&1|head -30; s2 sockets where scope ==  ...
 4. s2 sockets where exposure != loopback orderby port take 60 2>&1|head -70; s2 devices where bus.bottlenecked 2>&1 | grep -E "name|link_detail"
```

### `sonnet` (low) — `s2_doctor` · `27.84s` · 4 calls · `3/3` exact=3/3 · `$0.1284`

```text
 1. s2 doctor
 2. s2 memory vram-gpu-0; s2 device bt-10; s2 device net-0; s2 service MapsBroker; s2 service MapsBroker --help 2>&1 | head -30
 3. s2 describe services 2>&1 | head -40; s2 device usb-6; s2 service MapsBroker restart --dry-run 2>&1; s2 sockets where exposure!=none take 20 2>&1 | head -30
 4. s2 sockets where exposure=wildcard 2>&1 | head -30; s2 sockets where exposure=public 2>&1 | head -30
```

### `gpt-6.3-astra` (low) — `cold` · `185.97s` · 8 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-Date; Get-CimInstance Win32_OperatingSystem | Format-List Caption,BuildNumber,LastBootUpTime,TotalVisibleMemorySize,FreePhysicalMemory; Get-CimInstance Win32_PnPEnti ...
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance Win32_BaseBoard | Format-Table Manufacturer,Product; Get-CimInstance Win32_Processor | Format-Table Name; Get-Partition | Format-Table DiskNumber,Partiti ...
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$boot=(Get-CimInstance Win32_OperatingSystem).LastBootUpTime; $ev=Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$boot;Level=1,2,3}; $ev | Group-Object P ...
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$e=Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime=(Get-Date).AddDays(-14);Id=17,41,25,4231,4266,7023,219,6008,2042,36876,1023,129,153,157,7,51,55,18,19,200 ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-DnsClientNrptPolicy -Effective | Format-Table Namespace,NameServers; Get-DnsClientNrptRule | Format-Table Name,Namespace; Get-NetUDPEndpoint | Group-Object OwningPro ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='System';Id=17,41,25,7023,36876;StartTime=(Get-Date).AddDays(-14);Level=1,2,3} | ForEach-Object {"'$a=$_;switch($a.Id){17 {"$($a. ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-Process -Id 4816,20176 | Select-Object Name,Id; Get-Service UsoSvc; Get-WinEvent -FilterHashtable @{LogName='Application';Id=13,1000;Level=2;StartTime=(Get-Date).Add ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='Application';ProviderName='VSS';Id=13} -MaxEvents 1 | Format-List Message; Get-Service UsoSvc | Format-List Status,StartType; Ge ...
```

### `gpt-6.3-astra` (low) — `s2_ask` · `135.17s` · 8 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 ask "current hardware driver problems link speed storage health memory services network exposure audit"'
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 doctor; s2 describe | Select-Object -First 45'
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 device bt-10; s2 device net-0; s2 service MapsBroker; s2 memory; s2 storage; s2 metrics; s2 services where status=up and exposure=wildcard select id,pid'
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 sockets where exposure=wildcard; Get-NetConnectionProfile | Format-Table InterfaceAlias,NetworkCategory; Get-NetFirewallProfile -PolicyStore ActiveStore | Format-Tabl ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct | Format-Table displayName,productState; Get-NetAdapterAdvancedProperty -Name Ethernet -Regist ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='System';StartTime=(Get-Date).AddDays(-7);Id=17,7023} | Where-Object {"'$_.ProviderName -match '"'WHEA' -or "'$_.Message -match ' ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$port=Get-PnpDevice -PresentOnly | Where-Object InstanceId -like '"'PCI\\VEN_8086&DEV_7ABA*'; "'$port | Format-Table FriendlyName,Status; ($port | Get-PnpDeviceProperty  ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger';StartTime=(Get-Date).AddDays(-30)} | ForEach-Object { "'$_.TimeCreated.ToSt ...
```

### `gpt-6.3-astra` (low) — `s2_doctor` · `88.07s` · 8 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 doctor'
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 device bt-10; s2 device net-0; s2 service MapsBroker; s2 --help; Get-CimInstance Win32_OperatingSystem | Select-Object Caption,BuildNumber'
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "s2 service MapsBroker start --dry-run; s2 memory; s2 storage; s2 describe sockets; Get-NetAdapter | Format-Table Name,Status,LinkSpeed; Get-CimInstance Win32_PnPEntity - ...
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-PhysicalDisk | Format-Table FriendlyName,HealthStatus,OperationalStatus; Get-Partition -DriveLetter D | Format-List IsSystem,IsBoot,Type; Get-CimInstance Win32_Compu ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct | Format-Table displayName,productState; s2 sockets where state=listen and exposure ne loopbac ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance Win32_Process -Filter \"Name='s2.exe'\" | ForEach-Object { [regex]::Matches("'$_.CommandLine,'"'--read-only|--bind[= ]+["'^ ]+|--no-mdns|'"\\bserve\\b'). ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='System';Id=10111,2042,7000,7009,7011,7023,41;StartTime=(Get-Date).AddDays(-3)} | ForEach-Object {\""'$($_.Id) $($_.Message.Subst ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance Win32_PnPEntity -Filter \"Name LIKE '%UHD HDMI%'\" | Format-Table Name,Status,ConfigManagerErrorCode; Get-Service -DisplayName 'Koi Network Toolkit','*WS ...
```

### `gpt-6.3-astra` (medium) — `cold` · `230.59s` · 15 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-PhysicalDisk|Format-Table FriendlyName,MediaType,BusType,HealthStatus,OperationalStatus,Size;Get-Disk|Format-Table Number,F ...
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-Date; whoami; [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Admi ...
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-NetAdapter|Format-Table Name,InterfaceDescription,Status,LinkSpeed -AutoSize;Get-NetConnectionProfile|Format-Table Interfac ...
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$b=(Get-CimInstance Win32_OperatingSystem).LastBootUpTime;Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$b;L ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct|Format-Table displayName,productState;Get-NetTCPConn ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$dev=Get-PnpDevice -PresentOnly|Where-Object Status -ne '"'OK';"'$dev|Format-Table FriendlyName,Problem; $dev|Get-PnpDevicePr ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$s=(Get-Date).AddDays(-14);Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$s;Level=1,2,3} -MaxEvents 15000|Wh ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-PnpDevice -PresentOnly -Class Bluetooth,Display|Where-Object InstanceId -match '"'^(USB|PCI)'"'|Format-Table Status,Friendl ...
 9. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$p=Get-PnpDevice -PresentOnly|Where-Object InstanceId -like '"'PCI*';foreach("'$d in $p){$h=@{};Get-PnpDeviceProperty -Instan ...
10. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$s=(Get-Date).AddDays(-14);Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$s;ProviderName='"'Volsnap','Micros ...
11. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$r=Get-PnpDevice -PresentOnly -InstanceId '"'PCI\\VEN_8086&DEV_7ABA*';"'$r|Format-List FriendlyName,InstanceId;($r|Get-PnpDev ...
12. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$s=(Get-Date).AddDays(-14);Get-WinEvent -FilterHashtable @{LogName='"'System';ProviderName='Tcpip';Id=4231,4266;StartTime="'$ ...
13. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; Get-NetFirewallProfile -PolicyStore ActiveStore|Format-Table Name,Enabled;netsh advfirewall show currentprofile state;Get-Proce ...
14. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; "'$s=(Get-Date).AddDays(-14);Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$s;ProviderName='"'Tcpip','volsnap' ...
15. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$ProgressPreference='"'SilentlyContinue'; foreach("'$scope in '"'User','Machine'){\""'$scope OLLAMA_HOST=$([Environment]::GetEnvironmentVariable('"'OLLAMA_HOST',"'$scope ...
```

### `gpt-6.3-astra` (medium) — `s2_ask` · `197.99s` · 12 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 ask "read-only local hardware health device driver problems PCIe USB negotiated speeds storage SMART memory pressure service failures and network exposure"'
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 devices where binding=degraded or bus.bottlenecked s2 describe | Select-Object -First 65 Get-Date; (Get-CimInstance Win32_OperatingSystem) | Format-List Caption,Build ...
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 doctor; s2 devices bt-10; s2 memory; s2 storage; s2 ask "failed automatic services"; s2 describe sockets'
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "s2 sockets where state=listen and exposure ne loopback orderby port asc s2 sockets where protocol=udp and exposure ne loopback select process_name,port,exposure | Sort-O ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct | Format-Table displayName,productState Get-PhysicalDisk | Format-Table DeviceId,FriendlyName, ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$boot=(Get-CimInstance Win32_OperatingSystem).LastBootUpTime $events=Get-WinEvent -FilterHashtable @{LogName='"'System';StartTime="'$boot;Level=1,2,3} $events | Group-Ob ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 'Get-CimInstance Win32_PnPEntity | Where-Object {($_.PNPClass -eq '"'Bluetooth' -and "'$_.DeviceID -like '"'USB*') -or "'$_.DeviceID -like '"'PCI\\VEN_8086&DEV_7ABA*'} |  ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-DnsClientNrptPolicy -Effective | Select-Object Namespace,NameServers | Select-Object -First 8 Get-DnsClientNrptRule | Select-Object Name,Namespace,DisplayName | Sele ...
 9. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 'Get-DnsClientNrptRule | Format-List Name,Namespace,NameServers,Comment Get-NetUDPEndpoint -LocalPort 53 | Format-Table LocalAddress,OwningProcess Get-Service | Where-Obj ...
10. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command '$e=Get-WinEvent -FilterHashtable @{LogName='"'System';ProviderName='Schannel';Id=36876;StartTime=(Get-Date).AddDays(-7)} "'$e | ForEach-Object { $_.Properties[0].Value } ...
11. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-NetFirewallRule -PolicyStore ActiveStore -Enabled True -Direction Inbound | Where-Object DisplayName -match 'ollama|SMB-In' | ForEach-Object {"'$p=$_ | Get-NetFirewa ...
12. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "certutil.exe -error 0x80096004; Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Schannel';Id=36876;StartTime=(Get-Date).AddDays(-7)} | Where-Object {"'$_. ...
```

### `gpt-6.3-astra` (medium) — `s2_doctor` · `137.64s` · 9 calls · `3/3` exact=3/3

```text
 1. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 doctor'
 2. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 device bt-10; s2 device net-0; s2 service MapsBroker; s2 memory vram-gpu-0; s2 --help'
 3. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 's2 service MapsBroker start --dry-run; s2 storage; s2 memory; s2 describe sockets; s2 describe processes; s2 devices where problem_code ne 0; s2 devices where bus.bottle ...
 4. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 'hostname; Get-CimInstance Win32_OperatingSystem | Format-List Caption,BuildNumber,LastBootUpTime; sc.exe query MapsBroker; Get-NetAdapter | Format-Table Name,InterfaceDe ...
 5. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-CimInstance Win32_PnPEntity -Filter \"Present=True AND ConfigManagerErrorCode<>0\" | Format-Table Name,ConfigManagerErrorCode,DeviceID; Get-NetAdapterAdvancedPropert ...
 6. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-Date; Get-WinEvent -FilterHashtable @{LogName='System';Id=7031,7024,7034,7023,7011,7009,7000,4231,17,3,6,10111,219,2042,41;Level=1,2,3;StartTime=(Get-Date).AddDays(- ...
 7. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command 'Get-CimInstance Win32_PnPEntity | Where-Object {($_.PNPClass -eq '"'Bluetooth' -and "'$_.DeviceID -like '"'USB*') -or "'$_.DeviceID -like '"'USB\\VID_17E9*'} | Format-Ta ...
 8. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-WHEA-Logger','Tcpip';StartTime=(Get-Date).AddDays(-14)} | Group-Object Id,Message | ForE ...
 9. "C:\\Tools\\PowerShell\\7.6.5\\pwsh.exe" -Command "Get-NetUDPEndpoint | Group-Object OwningProcess | Sort-Object Count -Descending | Select-Object -First 5 Count,Name,@{n='Process';e={(Get-Process -Id "'$_.Name -ErrorAct ...
```

### `qwen3:14b` (default) — `cold` · `44.99s` · 6 calls · `2/3` exact=1/3

```text
 1. Get-PnpDevice -Status Error | Select-Object Name, InstanceId, Status
 2. Get-NetAdapter | Select-Object Name, InterfaceDescription, LinkSpeed, PhyAddress, MacAddress
 3. Get-Service | Where-Object { $_.Status -ne 'Running' } | Select-Object Name, Status, StartType, DisplayName
 4. Get-PhysicalDisk | Select-Object FriendlyName, HealthStatus, Usage, Size, UniqueId
 5. Get-WmiObject -Class Win32_PhysicalMemory | Select-Object BankLabel, Capacity, Speed, Manufacturer, SerialNumber
 6. Get-NetTCPConnection | Where-Object { $_.State -eq 'Listen' } | Select-Object LocalAddress, LocalPort, RemoteAddress, RemotePort, State, OwningProcess
```

### `qwen3:14b` (default) — `s2_ask` · `107.27s` · 6 calls · `2/3` exact=1/3

```text
 1. Get-Service | Where-Object { $_.Status -ne 'Running' } | Select-Object Name, Status, StartType
 2. Get-WmiObject Win32_PnPSignedDriver | Where-Object { $_.DriverDate -lt (Get-Date).AddDays(-30) } | Select-Object DeviceName, DriverDate, Manufacturer, DriverVersion
 3. Get-NetAdapter | Select-Object Name, InterfaceDescription, LinkSpeed, Speed, Status, MacAddress
 4. Get-PhysicalDisk | Select-Object FriendlyName, HealthStatus, Usage, Size, MediaType, CanPool, IsReadOnly, IsDegraded, IsOffline, IsSmartEnabled, PredictiveFailureCount
 5. Get-WmiObject Win32_ComputerSystem | Select-Object TotalPhysicalMemory, AvailableMemory, Manufacturer, Model, NumberOfProcessors, TotalNumberOfPorts, NumberOfLogicalProcessors, MaxNumberOfProcesses, MaxProcessMemorySize, ...
 6. Get-WmiObject Win32_ComputerSystem | Select-Object TotalPhysicalMemory, Manufacturer, Model, NumberOfProcessors, NumberOfLogicalProcessors, TotalNumberOfPorts
```

### `qwen3:14b` (default) — `s2_doctor` · `20.66s` · 1 calls · `3/3` exact=3/3

```text
 1. s2 doctor
```

### `qwen3:14b` (no-think) — `cold` · `27.71s` · 10 calls · `1/3` exact=1/3

```text
 1. Get-WmiObject -Class Win32_BIOS | Select-Object SMBIOSBIOSVersion,Manufacturer,SerialNumber,UUID
 2. Get-WmiObject -Class Win32_ComputerSystem | Select-Object Manufacturer,Model,TotalPhysicalMemory
 3. Get-WmiObject -Class Win32_NetworkAdapter | Where-Object { $_.Speed -ne $null } | Select-Object Name,Speed,NetConnectionStatus
 4. Get-WmiObject -Class Win32_LogicalDisk | Where-Object { $_.DriveType -eq 3 } | Select-Object DeviceID,Size,FreeSpace,VolumeName
 5. Get-WmiObject -Class Win32_Service | Where-Object { $_.StartName -eq "LocalSystem" -and $_.State -eq "Running" } | Select-Object Name,DisplayName,StartName,State
 6. Get-WmiObject -Class Win32_PhysicalMemory | Select-Object BankLabel,Capacity,Speed,Manufacturer
 7. Get-WmiObject -Class Win32_ShadowCopy | Select-Object Volume,CreationTime,Description
 8. Get-WmiObject -Class Win32_Share | Select-Object Name,Path,Description,Status
 9. Get-WmiObject -Class Win32_Environment | Where-Object { $_.VariableValue -match "temp" } | Select-Object VariableName,VariableValue
10. Get-WmiObject -Class Win32_SystemDriver | Where-Object { $_.Status -ne "OK" } | Select-Object Name,Description,Status
```

### `qwen3:14b` (no-think) — `s2_ask` · `22.72s` · 13 calls · `3/3` exact=3/3

```text
 1. s2 ask "List all hardware devices and their status"
 2. s2 ask "List all drivers and their status"
 3. s2 ask "Check link speeds for all network interfaces"
 4. s2 ask "List all services and their status"
 5. s2 ask "Check storage health and performance"
 6. s2 ask "Check memory usage and health"
 7. s2 ask "Check network exposure and firewall settings"
 8. s2 devices where binding=degraded or bus.bottlenecked
 9. s2 devices where bus.bottlenecked
10. s2 storage orderby available_mb desc
11. s2 memory
12. s2 sockets where state=listen and exposure ne loopback orderby port asc
13. s2 doctor
```

### `qwen3:14b` (no-think) — `s2_doctor` · `11.74s` · 4 calls · `3/3` exact=3/3

```text
 1. s2 doctor
 2. s2 device bt-10
 3. s2 devices where bus.bottlenecked
 4. s2 service MapsBroker
```

### `qwen3:30b-a3b` (default) — `cold` · `157.36s` · 4 calls · `1/3` exact=0/3

```text
 1. Get-PnpDevice -Status 'Error' | Select-Object Name, Status, DeviceID
 2. Get-NetAdapter | Select-Object Name, LinkSpeed
 3. Get-Service | Where-Object {$_.Status -eq 'Stopped'} | Select-Object Name, Status
 4. Get-Disk | Where-Object {$_.OperationalStatus -ne 'Online'} | Select-Object Number, OperationalStatus
```

### `qwen3:30b-a3b` (default) — `s2_doctor` · `79.41s` · 1 calls · `3/3` exact=3/3

```text
 1. s2 doctor
```

### `qwen3:30b-a3b` (no-think) — `cold` · `162.80s` · 5 calls · `1/3` exact=0/3

```text
 1. Get-PnpDevice -Status 'Error' | Select-Object -Property Name, Status, DeviceID
 2. Get-NetAdapter | Select-Object -Property Name, LinkSpeed
 3. Get-Service | Where-Object {$_.Status -ne 'Running'} | Select-Object -Property Name, Status
 4. Get-Disk | Where-Object {$_.HealthStatus -ne 'Healthy'} | Select-Object -Property Number, HealthStatus
 5. Get-NetFirewallProfile | Where-Object {$_.Enabled -eq $false} | Select-Object -Property Name, Enabled
```

### `qwen3:30b-a3b` (no-think) — `s2_doctor` · `196.23s` · 2 calls · `3/3` exact=3/3

```text
 1. s2 doctor
 2. s2 doctor
```

### `qwen3:4b-instruct` (default) — `cold` · `10.83s` · 5 calls · `1/3` exact=0/3

```text
 1. Get-WmiObject -Class Win32_NetworkAdapter | Where-Object { $_.NetConnectionStatus -ne 2 } | Select-Object Name, NetConnectionStatus, MediaType, MACAddress, Speed
 2. Get-WmiObject -Class Win32_DiskDrive | Select-Object Model, SerialNumber, Status, MediaType, Size
 3. Get-WmiObject -Class Win32_MemoryChip | Select-Object Capacity, Manufacturer, Speed, ModuleType
 4. Get-Service | Where-Object { $_.Name -like '*Service*' -or $_.Name -like '*Driver*' } | Select-Object Name, Status, StartType
 5. Get-Service | Where-Object { $_.Name -like 'Spooler' -or $_.Name -like 'BITS' } | Select-Object Name, Status, StartType
```

### `qwen3:4b-instruct` (default) — `s2_ask` · `13.81s` · 10 calls · `3/3` exact=3/3

```text
 1. s2 ask "list hardware components with current status and errors"
 2. s2 ask "check driver versions and update status for all devices"
 3. s2 ask "inspect network adapter properties including link speed and duplex"
 4. s2 ask "list active services and their current status"
 5. s2 ask "check storage device health and SMART status"
 6. s2 ask "inspect memory usage and physical RAM configuration"
 7. s2 doctor
 8. s2 device bt-10
 9. s2 devices where bus.bottlenecked
10. s2 service MapsBroker
```

### `qwen3:4b-instruct` (default) — `s2_doctor` · `9.28s` · 4 calls · `3/3` exact=3/3

```text
 1. s2 doctor
 2. s2 device bt-10
 3. s2 devices where bus.bottlenecked
 4. s2 service MapsBroker
```

### `qwen3:4b-instruct` (no-think) — `cold` · `12.41s` · 5 calls · `2/3` exact=1/3

```text
 1. Get-WmiObject -Class Win32_NetworkAdapter | Select-Object Name, Description, NetConnectionStatus, Speed, MACAddress | Where-Object { $_.NetConnectionStatus -ne 2 }
 2. Get-WmiObject -Class Win32_DiskDrive | Select-Object Model, SerialNumber, Status, MediaType, Capacity | Where-Object { $_.Status -ne 'OK' }
 3. Get-WmiObject -Class Win32_MemoryChip | Select-Object Capacity, Manufacturer, Speed, PartNumber | Where-Object { $_.Speed -lt 2400 }
 4. Get-Service | Where-Object { $_.Name -like 'Spooler*' -or $_.Name -like 'BITS*' -or $_.Name -like 'Wuauserv*' } | Select-Object Name, Status, StartType
 5. Get-NetAdapter | Select-Object Name, Status, LinkSpeed, MediaType, InterfaceDescription | Where-Object { $_.Status -ne 'Up' -or $_.LinkSpeed -lt 1000 }
```

### `qwen3:4b-instruct` (no-think) — `s2_ask` · `14.18s` · 12 calls · `3/3` exact=3/3

```text
 1. s2 ask "list hardware components with current status and errors"
 2. s2 ask "check driver versions and update status for all devices"
 3. s2 ask "inspect network adapter properties including link speed and duplex"
 4. s2 ask "list active services and their current status"
 5. s2 ask "check storage device health and SMART status"
 6. s2 ask "inspect memory usage and error logs"
 7. s2 doctor
 8. s2 device bt-10
 9. s2 services where autostart and status=down select id,display_name,exit_code,crashed,description
10. s2 devices where bus.bottlenecked
11. s2 storage orderby available_mb desc
12. s2 memory
```

### `qwen3:4b-instruct` (no-think) — `s2_doctor` · `9.84s` · 4 calls · `3/3` exact=3/3

```text
 1. s2 doctor
 2. s2 device bt-10
 3. s2 devices where bus.bottlenecked
 4. s2 service MapsBroker
```

### `zai-coding-plan/glm-5.3-flash` (default) — `s2_doctor` · `228.94s` · 38 calls · `3/3` exact=3/3

```text
 1. s2 doctor
 2. s2 service MapsBroker
 3. s2 device net-0
 4. s2 device bt-10
 5. s2 --help
 6. s2 storage
 7. s2 devices where problem_code ne 0
 8. s2 devices where bus.bottlenecked
 9. s2 memory having pools
10. s2 services where status=down
11. s2 processes orderby working_set_mb desc take 12
12. s2 sockets
13. s2 this
14. s2 processes where name=koi.exe
15. s2 services where crashed=true
16. Get-CimInstance Win32_Process -Filter "ProcessId=20176 OR ProcessId=35444 OR ProcessId=27292" | Select-Object ProcessId,Name,ExecutablePath,CommandLine | Format-List
17. Get-NetAdapter | Select-Object Name,InterfaceDescription,Status,LinkSpeed,FullDuplex,DriverVersion,DriverDate,DriverDescription | Format-Table -AutoSize
18. s2 service MapsBroker having dependencies
19. Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'koi' -or $_.DisplayName -match 'koi' -or $_.PathName -match 'koi' } | Select-Object Name,State,StartMode,StartName,PathName | Format-List
20. Get-NetAdapterAdvancedProperty -Name 'Ethernet' | Select-Object DisplayName,DisplayValue,RegistryKeyword,RegistryValue | Format-Table -AutoSize
21. Get-NetFirewallProfile | Select-Object Name,Enabled,DefaultInboundAction,DefaultOutboundAction,AllowInboundRules | Format-Table -AutoSize
22. Get-NetAdapterHardwareInfo -Name 'Ethernet' | Format-List
23. pnputil /enum-devices /problem
24. [Environment]::GetEnvironmentVariable('OLLAMA_HOST','Machine'); [Environment]::GetEnvironmentVariable('OLLAMA_HOST','User')
25. s2 service MapsBroker disable --dry-run
26. s2 service MapsBroker restart --dry-run
27. Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' | Format-List; Get-ItemProperty 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' | Format-List
28. Get-ChildItem 'E:\repo\github\sylin-org' -Directory | Select-Object -ExpandProperty Name
29. Get-ScheduledTask | Where-Object {$_.TaskName -match 'koi'} | Select-Object TaskName,TaskPath,State | Format-Table -AutoSize
30. Get-PhysicalDisk | Select-Object FriendlyName,MediaType,BusType,HealthStatus,OperationalStatus,@{n='SizeGB';e={[math]::Round($_.Size/1GB)}} | Format-Table -AutoSize
31. pnputil /enum-drivers | Select-String -SimpleMatch 'Bluetooth' -Context 4,2
32. tasklist /svc /fi "PID eq 2880"
33. Get-CimInstance Win32_Service | Where-Object { $_.ProcessId -eq 20176 } | Select-Object Name,DisplayName,State,StartMode,StartName,PathName | Format-List
34. Get-NetConnectionProfile | Select-Object Name,InterfaceAlias,NetworkCategory | Format-Table -AutoSize
35. Get-ScheduledTask | ForEach-Object { $t = $_; foreach ($a in $t.Actions) { if ($a.Execute -match 'koi') { [PSCustomObject]@{TaskPath=$t.TaskPath; TaskName=$t.TaskName; State=$t.State; Execute=$a.Execute; Arguments=$a.Arg ...
36. Get-ScheduledTask | Where-Object { ($_ | Out-String) -match 'koi' } | Select-Object TaskPath,TaskName,State | Format-Table -AutoSize
```
