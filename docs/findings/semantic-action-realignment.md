# Architectural Review — S² Typed Action Invocation and Semantic Realignment

**Date:** 28 December 2026\
**Scope:** Independent architectural evaluation of resource-first, type-driven action invocation (`<subject> do <verb>`) in S²\
**Inspected Baseline:** `sylin-org/s2` working tree on `main` (`09e8f46`, workspace `0.5.0`, including uncommitted modernization work from `generic-invokers-specific-implementors.md`) and sibling `sylin-org/LinqR` (`dev` at `5098737`, released `0.4.0` vs `0.3.1` currently pinned in `s2/Cargo.toml`)\
**Status:** Approved architectural specification (decisions locked on 28 December 2026) — ready for wave-gated ablative implementation

---

## A. Executive Recommendation

**Verdict: Adopt with substantial revisions (locked for ablative greenfield cutover).**

Evolving S² toward a **4-zone, resource-first, type-driven language** (`[Scope] [Subject / Selection] <plan | do> [Action Pipeline] [as <format>]`) is **architecturally sound, ergonomically superior for both humans and autonomous agents, and a natural completion of the unified `Catalog` + `CommandPlan` + `Outcome` architecture already built in S²**. The preliminary proposal in [typed-action-invocation-review.md](typed-action-invocation-review.md) is adopted with **six locked revisions**:

1. **Keep canonical action nodes as the sole authorization & contract authority, bound explicitly via `ActionBinding` on owning `ContextModule`s** — never infer actionability from Rust row types (`PackageRecord` backs both `package.inventory` and `package.updates`) and never create a parallel verb registry in the parser or discovery layer.
2. **Adopt a 4-zone parser with an honest `plan` vs `do` router — zero `--apply` and zero `--dry-run` flags in the semantic language.**
   - **`plan <verb>`** *always* previews (dry-run, zero side effects, allowed on HTTP `GET` and read/plan permits).
   - **`do <verb>`** *always* executes (commits, subject to policy/permissions/preflight checks, HTTP `POST` only).
   - Within **Zone 1** (before `plan`/`do`), `and` is strictly a boolean filter operator inside `where`. Within **Zone 3** (after `plan`/`do`), `and` chains sequential verbs on the *same* subject (`package do refresh and upgrade`, `update do check and install scope=security`). Pure stream/data post-processors (`duck`, `gate`, `preroll`, `as mp4`, `as json`) remain read-only stages in Zone 3/4, never conflated with `do` (`Run` permissions).
3. **Enforce strict wire-envelope separation by syntactic cardinality, never by runtime match count.** A single-target invocation (`service/nginx do restart`) returns a single-target receipt; a selection invocation (`service.inventory where id=nginx do restart`) **always** returns a typed `SelectionActionReceipt`—whether 0, 1, or 10 rows match. Polymorphic JSON shapes that change between 1 match and 2 matches break automation and agents.
4. **Control bulk blast radius honestly without artificial small business caps.** Unfiltered `PerItem` bulk mutations (`s2 service.inventory do restart`) are rejected fail-closed at parse/admission time (`SelectionRequirement::FilterRequired`). Do **not** impose low business caps like `32`/`64`/`128` that break legitimate hosts with 190 pending updates; instead use a single high internal `LinqR::AllOrError(4_096)` completeness/DoS ceiling so selections never silently truncate or OOM, paired with explicit `plan` vs `do` and `CapabilityPolicy`/`Permit` enforcement.
5. **Upgrade S² from `linqr-wire 0.3.1` to sibling `LinqR 0.4.0` (`afc05d1`) instead of reinventing selection machinery in S².** Direct inspection of sibling `LinqR` reveals that `0.4.0` **already ships `KeyedSelection<T>` + `KeyedAnswer` + `AllOrError` capacity probing + `WireDelivery::KeyedSnapshot`**, which enforces nearly every query-preservation rule needed for safe typed selection out of the box.
6. **Execute a clean ablative greenfield cutover (zero back-compat shims).** Migrate `power.policy` to `power.policy plan|do awake` / `restore` (deleting `OperationSelector::Subcommand` and `CommitMode::PreviewByDefaultApply`), unify the install verb across `update do install`, `updates where ... do install`, and `suggestions where ... do install` (eliminating `system.update.apply` and `updates do update`), and delete `run`, `--apply`, `--dry-run`, `parse_namespace_run`, `S2Command::NamespaceRun`, and all 13 hardcoded `run ...` emitters in `s2-web/ui/app.js` in one coordinated pass with helpful parse-error hints.

### Core Trade-Off Summary

| Dimension | Gain | Cost / Risk |
|---|---|---|
| **Language coherence** | One 4-zone grammar across inspect (`service/nginx`), read (`service/nginx.status`), watch (`display.capture + playback.samples as mp4`), preview (`plan`), and execute (`do`), with zero `--dry-run`/`--apply` flags and one `install` verb across updates & suggestions. | Requires migrating CLI docs, `app.js` UI command emitters, setup hints, and tests in one ablative pass. |
| **Operational safety** | Eliminates the `run package.suggestion.install` empty-args-means-all footgun and removes the hidden contradiction where `do` silently previewed some resources and executed others; centralizes selection completeness, drift revalidation, and preflight checks in `s2-engine`. | Multi-target `do` executes live when called (just like single-target `do`); safety rests honestly on `FilterRequired`, `plan` vs `do`, `CapabilityPolicy`/`Permit`, HTTP `GET` refusal, and `SelectionActionReceipt`. |
| **Provider honesty** | Prevents `updates where origin=security do install` from silently broadening into `apt upgrade` or `winget upgrade --all`. | Only providers with proven candidate-version pinning (initially APT and WUA, not Alpine/Void/Arch/FreeBSD/NixOS/Guix) can enable exact selected updates. |

---

## B. Current Implementation (Source-Backed Architecture Map)

The working tree incorporates substantial uncommitted modernization from [generic-invokers-specific-implementors.md](generic-invokers-specific-implementors.md) (WP0–WP4+): shared command admission (`admission.rs`), transport-independent outcome classification (`outcome.rs`), shared service lifecycle execution (`adapter/service.rs`), shared update planning (`update.rs`), and the unified capability catalog (`catalog.rs` + `catalog/contracts.rs`).

### End-to-End Execution Pipeline

```text
Input (CLI tokens | HTTP GET/POST | Stdio/HTTP MCP | Web Console | Fleet member)
  │
  ├─► 1. Tokenize & Parse (crates/s2-engine/src/linq_parser/)
  │     ├─ mod.rs:285-350       tokenize_command_str(), top-level `then`/`also` split (`ask` exempt)
  │     ├─ mod.rs:544-605       verb-first (`get`/`set`/`run`/`watch`/`describe`/`ask`/`setup`)
  │     │                       OR bare resource (`<path> describe`, `<path> watch`, `<path> [query]`)
  │     ├─ namespace.rs:27-57   unkeyed Shape::Inventory -> S2Command::Query(DomainQuery)
  │     │                       keyed items / non-inventory -> S2Command::NamespaceGet
  │     └─ namespace.rs:300-355 `set` / `run` -> S2Command::NamespaceSet / NamespaceRun
  │
  ├─► 2. Addressing & Static Contracts (crates/s2-spec/src/)
  │     ├─ path.rs:43-170       NamespacePath::parse(): slash (`service/nginx`) vs bracket (`service[nginx.service]`)
  │     ├─ catalog.rs:19-185    10 ContextModules, 167 ResourceNodes (21 Action, 14 Control, 44 WatchContract)
  │     ├─ catalog/contracts.rs CommitMode (Immediate | PreviewByDefaultApply), OperationSpec, WatchContract
  │     └─ discovery.rs:259-280 VerbDescriptor synthesis (splits between keyed `/k.*` children vs policy verbs)
  │
  ├─► 3. Admission & Pre-Acquisition Authorization (crates/s2-engine/src/admission.rs)
  │     ├─ CommandPlan::visit() [L77-196]   walks full AST (max 128 clauses, watch terminal-only, no remote snapshot)
  │     ├─ CommandPlan::authorize() [L45-75] checks every Effect against TrustRing + read_only_clamp + LAN refusal
  │     └─ S2Command::preview() [L205-248]  forces dry_run=true; rejects `--apply` + preview conflicts
  │
  ├─► 4. Context Dispatch & Native Execution (crates/s2-engine/src/context/)
  │     ├─ context/mod.rs:499-585 execute(ResourceRequest): re-validates selector, re-checks policy, dispatches by owner
  │     ├─ context/runtime.rs:254 -> adapter/service.rs:146  invoke_service() -> S2Response::Mutation(MutationReceipt)
  │     ├─ context/packages.rs:28 -> suggestions.rs:40       install() -> S2Response::NamespaceReceipt
  │     ├─ context/packages.rs:36 -> update.rs:116           UpdatePlan::run() -> S2Response::NamespaceReceipt
  │     ├─ context/power.rs:4     -> power_policy.rs:148     execute() -> S2Response::NamespaceReceipt
  │     └─ context/mod.rs:270-360 LinqR ask_rows() + correlate() via Permit + AuthorizedRule::matching_keys
  │
  ├─► 5. Fleet Fan-Out (crates/s2-engine/src/fleet_exec.rs + crates/s2-fleet/)
  │     ├─ fleet_exec.rs:29-160   plan_member() + authorize(); local initiator preview; global merge via linqr_wire::federated
  │     ├─ member.rs:29-158       explicit Windows broker allowlists (WORKLOAD_READ / SUGGESTION_READ)
  │     └─ trust.rs:15-77         verified vs ambient transport classification
  │
  └─► 6. Outcome Classification & Transport Framing
        ├─ outcome.rs:18-99       Disposition::{Preview, Accepted, PendingReboot, Complete, Skipped, Partial, Failed, Unknown}
        ├─ routes/query.rs:493    HTTP GET rejects parsed.plan()?.mutates() (405 Method Not Allowed)
        ├─ mcp.rs:26-74           shared stdio/HTTP JSON-RPC (`s2_discover`, `s2_exec`); rejects streams pre-effect
        └─ cli/exec.rs + render/  CLI exit code from response.action_failed(); generic ops/receipt rendering
```

### Observed Ownership Assessment

| Layer | Already Clean & Reusable | Duplicated or Structurally Incomplete |
|---|---|---|
| **Catalog (`s2-spec`)** | Single owner per path across 10 contexts; compile-time uniqueness & moniker checks; `CommitMode`, `WatchContract`, `ProviderContract`, `PresentationHint`. | Three disjoint concepts of "verb": `ResourceNode.verbs` (`PolicyVerb`), `OperationSpec` (only 8 nodes), and `discovery.rs:259` prefix-scanning `/k.*` children for inventories. |
| **Admission (`admission.rs`)** | Single pre-effect AST validator (`CommandPlan`) shared by CLI, HTTP GET/POST, MCP, and fleet; rejects infeasible batches and non-terminal watches before any provider call. | `S2Command::preview()` (`admission.rs:230-237`) converts fleet commands by string-appending `" --dry-run"` and re-parsing—fragile for `do` clauses and `--apply` controls. |
| **Outcomes (`outcome.rs`)** | `Disposition` + `action_failed()` unify CLI exit codes, MCP `isError`, and fleet partial/failed/skipped aggregation without inspecting prose. | Two parallel receipt envelopes persist: `MutationReceipt` (services only) vs `NamespaceReceipt` (all other 16 actions + all 14 controls). |
| **Execution engines** | `adapter/service.rs::invoke_service`, `power_policy.rs::execute`, and `update.rs::UpdatePlan` already isolate generic planning/verification from thin native ports. | `suggestions.rs::select` (`L14-15`) treats empty `ids` as "all installable"; `packages.rs` `package.upgrade` accepts zero target filters and maps to unconditional manager-wide upgrades. |
| **LinqR integration** | `ask_rows()` and `correlate()` use `Permit` + `Questions::compile` + `AuthorizedRule::matching_keys` cleanly. | S² still pins `0.3.1`, missing `LinqR 0.4.0`’s `KeyedSelection<T>`, `KeyedAnswer`, and `AllOrError` snapshot completeness guarantees. |

---

## C. Critical Findings Register

| ID | Area | Severity | Evidence & Architectural Impact |
|---|---|---|---|
| **F01** | **Correctness / Safety** | **Critical** | **Omitted IDs in `suggestions.rs:14-15` mean "install all eligible."** Passing an empty slice (`&[]`) from a zero-match `where` selection into `suggestions::install` would silently install *every* eligible suggestion on the host. Must split `Selection::Explicit(Vec<String>)` vs `Selection::AllEligible` (and ban `AllEligible` from selection-driven `do`). |
| **F02** | **Wire Contract / API** | **High** | **Dual receipt envelopes (`MutationReceipt` vs `NamespaceReceipt`) and undefined multi-target shape.** `run service/Spooler.restart` emits `kind: "mutation"` while `run update.check` emits `kind: "namespace_receipt"`. Returning a single receipt for 1-row selections and a list for 2-row selections would create a polymorphic JSON hazard. |
| **F03** | **Security / Ops Safety** | **High** | **Unfiltered bulk `do` is hazardous on `PerItem` inventories.** `s2 service.inventory do restart` has no predicate and would target critical daemons (`sshd`, `koi`, `s2`, init helpers). Bulk `PerItem` actions require an explicit predicate (`SelectionRequirement::FilterRequired`), complete snapshot proof (`AllOrError(4_096)`), and explicit `plan` vs `do` semantics. |
| **F04** | **Grammar / Parsing** | **High** | **`do`/`plan` are currently valid data, slash selectors split at the first dot, and media pipelines rely on ad-hoc `in_where` scanning.** Verified in [typed-action-invocation-review.md](typed-action-invocation-review.md), [path.rs](../../crates/s2-spec/src/path.rs#L130-L143), and [pipeline_parse.rs](../../crates/s2-engine/src/linq_parser/pipeline_parse.rs#L62-L89): `service.inventory where id eq do` parses today, and `service/nginx.service` splits into key `nginx` + invalid member `service` (requiring `service[nginx.service]`). A 4-zone parser (`[Scope] [Subject/Selection] <Stage/Router> [Sink]`) parses `plan`/`do` contextually at the Zone-2/Zone-3 boundary without breaking literal operands in Zone 1. |
| **F05** | **LinqR Alignment** | **High** | **S² pins `LinqR 0.3.1` while sibling `LinqR 0.4.0` (`afc05d1`) already ships `KeyedSelection<T>`.** Re-implementing bounded complete keyed selections, key-column extraction, and `WireDelivery::KeyedSnapshot` restrictions in S² would duplicate upstream LinqR functionality. One small gap remains upstream: `matching_keys` retains duplicate keys (`exec.rs:191`); S² or an upstream `unique_matching_keys` helper must reject duplicates fail-closed. |
| **F06** | **Native Provider Reality** | **High** | **`updates where ... do install` cannot be safely backed by current `package.upgrade` paths.** [context/packages.rs:20](../../crates/s2-engine/src/context/packages.rs#L20) rejects arguments on `package.upgrade`, and Linux APT (`packages.rs:1628`), Windows WinGet (`packages.rs:507`), and FreeBSD pkg (`packages.rs:412`) execute broad manager upgrades. Supporting `updates where ... do install` requires a brand-new candidate-pinned native transaction contract (matching `apt_security.py`’s proof bar). |
| **F07** | **Catalog Consistency** | **Medium** | **Three inconsistent definitions of "verb" across `Catalog` and `discovery.rs`.** `ResourceNode.verbs` holds `PolicyVerb` (`Read`/`Stream`/`Write`/`Run`); `ResourceNode.ops` holds `OperationSpec` (only 8 nodes); `discovery.rs:259-279` synthesizes `VerbDescriptor`s by prefix-matching `/k.*` children for `.inventory` nodes and falling back to `PolicyVerb` elsewhere. `describe package.suggestion.inventory` lists zero verbs even though `package.suggestion.install` targets it. |
| **F08** | **Semantic Consistency** | **Medium** | **`system.power.policy` abuses `set` for verb dispatch (`OperationSelector::Subcommand`) and `CommitMode::PreviewByDefaultApply`.** `set power.policy awake --apply` and `set power.policy restore --apply` ([power.rs:57](../../crates/s2-spec/src/context/power.rs#L57), [contracts.rs:64-70](../../crates/s2-spec/src/catalog/contracts.rs#L64-L70)) are subcommand actions masquerading as property writes. Migrating them to `power.policy plan|do awake` and `power.policy plan|do restore` makes `set` purely declarative value assignment and lets both `OperationSelector::Subcommand` and `CommitMode::PreviewByDefaultApply` be deleted cleanly. |
| **F09** | **Fleet Safety** | **Medium** | **`fleet/all global ... do` would violate per-host authority and transactional boundaries.** Global queries merge rows across hosts into a single sorted/truncated table (`fleet_exec.rs:59-83`). Executing a mutation after a cross-host merge creates unresolvable cross-host partial failure, stale cross-host ranking, and ambiguous authorization. `global` must remain strictly read-only and be rejected before fan-out if paired with `do`. |
| **F10** | **Fleet Preview Fragility** | **Medium** | **`S2Command::preview()` rewrites fleet commands via string concatenation.** [admission.rs:230-237](../../crates/s2-engine/src/admission.rs#L230-L237) appends `" --dry-run"` to `inner_cmd` and re-parses. For `PreviewByDefaultApply` operations (which reject `--dry-run` + `--apply` or omit `--apply` to preview) and `do` clauses with trailing arguments, string surgery is brittle; fleet commands should normalize via typed command serialization or an explicit wire `dry_run` field. |
| **F11** | **Transport Parity / Migration** | **Medium** | **Web Console (`s2-web/ui/app.js`) hardcodes at least 13 `run ...` command strings** (lines 1620, 4263, 4314, 4551, 4745, 5357, 5744, 7483, 7642, 9679) plus `s2-cli/src/setup.rs`, `HOWTO.md`, and mixed-version fleet peers. Retiring `run` requires migrating all generated emitters atomically and ensuring older peers return clean parse errors without retrying mutations. |
| **F12** | **Concurrency / Drift** | **Medium** | **Service selection drift & dependency overlap.** Even with `invoke_service` revalidating `id` and `binary_path` (`service.rs:167-177`), a filtered selection `where status=down do start` can drift between selection and item `N` (e.g., starting service A triggers dependency B, or B changes state). Per-item execution must revalidate both identity AND continued predicate satisfaction (`AuthorizedRule::matches`) immediately before each dispatch and refuse overlapping dependency cycles or ambiguous ordering. |
| **F13** | **Security Boundary** | **Low** | **Windows relay broker allowlists (`s2-fleet/src/member.rs:29-158`) must stay explicitly read-only and independent.** `suggestion_read()` explicitly parses `S2Command` and admits only read queries plus `power.policy` dry-run previews. Any new `S2Command::ActionInvoke` / `SelectAction` variant must fail closed (`None`) in `member.rs` by default unless explicitly opted in for preview-only safe queries. |
| **F14** | **Discovery / UX** | **Low** | **Five-way capability distinction is only partially visible to agents.** Agents need to distinguish: (1) *declared* operations on the resource type, (2) *provider-supported* on this OS/distro, (3) *currently feasible* (hardware/session/package-manager state), (4) *caller-permitted* (`TrustRing` + `read_only` + policy overrides), and (5) *instance-applicable* (e.g. `can_stop=false` or `installable=false`). Today these are split across `DescribeDomain.verbs`, `DescribeNamespace.ops`, `CapabilityAvailability`, and row fields. |

---

## D. Alternative Designs

### Comparison of Operation Ownership Models

| Model | Description | Strengths | Fatal Flaws / Weaknesses | Verdict |
|---|---|---|---|---|
| **1. Rust Entity Types** (`impl Actionable for PackageRecord`) | Attach verbs directly to the Rust row struct. | Compile-time type safety; zero runtime lookup. | **Broken semantics:** `PackageRecord` is shared by `package.inventory` (installed) and `package.updates` (pending). `DeviceRecord` backs both `device.inventory` and `gpu.inventory`. Rust struct ≠ semantic capability. | **Reject** |
| **2. Semantic Resource Types** (new `SemanticType` enum in `s2-spec`) | Introduce a nominal type layer (`Service`, `InstalledPackage`, `PendingUpdate`) separate from `ResourceNode`. | Clean conceptual domain modeling; decoupled from Rust structs. | Adds a redundant indirection layer: 1:1 with `Catalog` roots/inventories for 95% of S², creating a second registry to maintain alongside `Catalog`. | **Reject** |
| **3. Inventory Declarations Only** | Attach operations only to `Shape::Inventory` nodes. | Clean for `service.inventory` and `package.suggestion.inventory`. | Cannot model singleton subjects (`power do reboot`, `update do check`, `substrate do restart`, `clipboard do clear`, `session do lock`) or tables (`package.updates`). | **Reject** |
| **4. Derived from Canonical Action Nodes** | Infer valid `subject do verb` solely by stripping prefixes from `Shape::Action` paths (like `discovery.rs:259` does today). | Zero extra declarations for simple `/k.*` children. | Breaks whenever subject ≠ action prefix (`package.suggestion.inventory` → `package.suggestion.install`; `package.updates` → exact update plan), and cannot encode cardinality, key column, or execution strategy (`PerItem` vs `SingleTransaction`). | **Reject** |
| **5. Explicit Source-to-Action Bindings** (free-standing binding table) | A standalone table mapping `(source_path, verb) -> action_path`. | Fully expressive; handles all shapes and strategies. | Detaches bindings from owning `ContextModule`s, creating a centralized god-table that contradicts S²’s bounded-context DDD rule. | **Reject** |
| **6. Context-Owned `ActionBinding` on `ContextModule` → Canonical Action Node** *(Recommended)* | Each `ContextModule` declares `bindings: &'static [ActionBinding]` linking `(subject_path, cardinality, verb) -> canonical_action_path` + `ExecutionStrategy` + `SelectionRules`, validated at compile time in `Catalog`. | Preserves bounded-context ownership; keeps canonical `Shape::Action` nodes as sole policy/elevation/param authority; supports singletons, keyed items, inventories, and tables uniformly; zero parser strings; powers discovery automatically. | Slightly more verbose than prefix inference; still keeps canonical `Action` nodes in `Catalog` alongside their `ActionBinding`s. | **Adopt** |

### Strongest Argument Against Our Preferred Design (Steel-Man Critique)

The strongest critique of **resource-first `do` with `ActionBinding`s** is that **S² already has a working, uniform, unambiguous grammar (`get` / `set` / `run` / `watch`)** and that adding selection-driven `do` introduces real operational complexity (multi-target partial failure, drift revalidation, preview-vs-live staleness, new `SelectionActionReceipt` envelopes, and migrating `app.js` + docs + fleet peers) primarily to serve **two or three concrete bulk workflows** (`package.suggestion.inventory`, `service.inventory`, and eventually `package.updates`).

Under that counter-argument, keeping `run` for singletons/keyed actions and adding a narrower `--where` or explicit ID list on `package.suggestion.install` would avoid touching the core grammar or retiring `run`.

**Why we still recommend adopting (with our 5 revisions):**
1. The resource-first flow (`subject` → inspect → filter → `do verb`) is fundamentally cleaner for both human terminal iteration (append `do restart --dry-run` to the exact query you just inspected!) and AI agents (discover a resource once, see its fields *and* its callable verbs in one contract).
2. Keeping `run` alongside `do` permanently would violate S²’s greenfield single-mechanism discipline; doing a disciplined, single-cutover realignment now (while S² is still `0.x` Prelude!) is far cheaper than carrying split imperative/declarative syntax into `1.0`.
3. Because S² already completed `Catalog`, `CommandPlan`, `Disposition`, `invoke_service`, and `UpdatePlan`—and `LinqR 0.4.0` already ships `KeyedSelection<T>`—the actual incremental code required in `s2-engine` is small and strictly additive to existing invariants.

---

## E. Recommended Semantic Language (4-Zone Grammar)

Every S² statement follows one consistent 4-zone skeleton:

```text
[ 1. Scope ]    [ 2. Subject / Selection ]          [ 3. Stage / Router ]                        [ 4. Output / Sink ]
fleet/all       service.inventory where status=down do start                                     as json
                update                              plan check and install scope=security        as json
                playback.samples + display.capture  watch  duck by ... and gate by ...           as mp4
                display.capture                     (snapshot)                                   as png
```

### Construct Responsibilities (Minimal Orthogonal Core)

| Construct | Role in Realigned Language | Keep / Change / Retire |
|---|---|---|
| **Bare `<subject>` / `get`** | Observe a singleton, keyed item, member property, or query an inventory/table. (`get` stays as an optional explicit read verb for symmetry with `set` and scripting clarity.) | **Keep** |
| **`set <control> <value>` / `plan set <control> <value>`** | Declarative scalar/blob property assignment (`set playback.volume 0.5`, `set appearance.theme dark`, `set clipboard.content ...`, `set host.name box1`). Never used for subcommand actions. | **Keep** *(narrowed to pure value assignment; `plan set` previews)* |
| **`<subject> plan <verb> [args]`** | Universal dry-run / preview router on singletons, keyed items, and selections. **Always** non-mutating, allowed on HTTP `GET` and read/plan permits. | **Add (Canonical)** |
| **`<subject> do <verb> [args]`** | Universal live execution router on singletons, keyed items, and bounded selections. **Always** executes (never lies by secretly previewing), HTTP `POST` only. | **Add (Canonical)** |
| **Zone-3 `and`** | Sequential verb pipeline on the **same subject** inside `plan` / `do` (`package do refresh and upgrade`, `update do check and install scope=security`), and pass chaining in media streams (`duck by ... and gate by ...`). | **Add (Zone-3 Pipeline)** |
| **`run`, `--apply`, `--dry-run`** | Legacy imperative prefix and CLI-style execution-mode flags. Redundant once `plan` / `do` own preview vs execute across all actions. | **Retire (Ablative)** *(emit helpful parse hints pointing to `plan` / `do`)* |
| **`watch`** | Subscribe to live stream/state/inventory changes (read-only Zone-3 stage with optional media passes and Zone-4 `as <format>` sink). Never combined with `do` in the same clause. | **Keep** *(read-only boundary preserved)* |
| **`then` / `also`** | Top-level sequential (`then`) and concurrent (`also`) batch composition across **different** commands/subjects (up to 128 clauses; watch terminal-only in `then`). | **Keep** |
| **`describe` / `ask`** | Cold zero-I/O discovery (`describe <subject>` / `<subject> describe`) and natural-language intent lookup (`ask <intent>`). | **Keep** *(enrich `describe` with bound `actions`)* |
| **`setup`** | Host bootstrap/readiness CLI workflow (firewall, permissions, interactive helper consent). **Not** part of the query/action algebra. | **Keep as CLI command** *(delegate installs internally to engine bindings)* |

### Precise Grammar (EBNF)

```ebnf
command         := ask_cmd
                 | seq_batch ;

seq_batch       := par_batch ( "then" par_batch )* ;
par_batch       := clause ( "also" clause )* ;

clause          := [ scope ] ( prefix_cmd | subject_cmd ) [ sink_clause ] ;
scope           := "this"
                 | "fleet/" fleet_target [ "global" | "per_host" ] ;

prefix_cmd      := "help" | "doctor" | "card" | "this"
                 | "describe" [ subject_path ]
                 | "explain" target_text
                 | "setup" [ setup_category ]
                 | "snapshot" [ file_path ]
                 | "diff" file_path
                 | "get" subject_path [ read_tail ]
                 | [ "plan" ] "set" control_path value_args
                 | "watch" watch_spec ;

subject_cmd     := subject_path "describe"
                 | subject_path "watch" [ watch_tail ]
                 | subject_path [ selection_clauses ] action_router action_pipeline
                 | subject_path [ read_tail ] ;

subject_path    := canonical_or_moniker_path [ item_selector [ "." member_path ] ] ;
item_selector   := "/" simple_key                 (* no dots, slashes, brackets, whitespace *)
                 | "[" exact_key "]" ;            (* lossless: permits dots e.g. service[nginx.service] *)

selection_clauses := ( "where" predicate_expr )+ ;  (* Zone 2: predicates only; NO select/orderby/take/skip/groupby/having/watch *)

action_router   := "plan" | "do" ;                (* Zone 2 -> Zone 3 boundary; plan = preview, do = execute *)
action_pipeline := action_step ( "and" action_step )* ;
action_step     := action_verb [ action_args ] ;  (* action_verb must match a declared ActionBinding on subject_path *)

sink_clause     := "as" format_ident [ format_opts ] ;  (* Zone 4: as json | csv | table | png | wav | mp4 *)
```

### Disambiguation, Tokenization & Error Recovery Rules

1. **Zoned recognition of `plan`, `do`, and `and` (zero breakage of literal data):**
   - Top-level batch splitting handles `then` / `also` first (respecting quotes and parentheses).
   - Inside a clause, **Zone 2** (`subject_path` + optional `where` predicates) treats `and` / `or` strictly as boolean filter operators, and consumes `do` / `plan` as literal values whenever an operator (`=`, `eq`, `!=`, `contains`, etc.) immediately precedes them (`service.inventory where id eq do`).
   - Only at a Zone-2/Zone-3 clause boundary (`depth == 0`, after a complete `subject_path` or complete `where` predicate) does unquoted `plan` or `do` switch the parser into **Zone 3** (`parse_action_pipeline`).
   - Inside **Zone 3**, unquoted `and` splits sequential verb steps on the **same subject** (`package do refresh and upgrade`, `update plan check and install scope=security`). Literal `"and"` as an argument value is passed quoted.
   - Multi-step `and` pipelines are supported on **singleton/keyed subjects** (`ActionInvoke`, stop-on-failure) and on **collections** (`SelectAction`) strictly **per-item** (so each item completes step 1 → step 2 before advancing, avoiding partial fleet-wide stop states) — or restricted to compatible bindings declared in `Catalog`.
   - A malformed Zone-3 tail (missing verb, unknown verb, `plan`/`do` after disallowed clauses like `select`/`take`/`orderby`/`watch`, or trailing legacy `--dry-run`/`--apply`) **always returns a parse error with a corrective hint**—it must **never** silently fall back to parsing as a read.
2. **Dotted collection keys (`service/nginx` vs `service[nginx.service]`):**
   - Preserve the existing [path.rs](../../crates/s2-spec/src/path.rs#L70-L155) rule verbatim: `service/nginx` is preferred for ordinary keys without dots; `service[nginx.service]` is lossless for dotted keys (e.g., systemd unit names or dotted package names).
   - Error recovery: if `service/nginx.service do restart` fails because `service` is not a member of `system.service`, emit a targeted hint: *"Keys containing dots require brackets: `service[nginx.service] do restart`."*
3. **Ablative retirement hints:**
   - `s2 run power.reboot` → parse error with hint: *"The `run` prefix has been retired. Use `power do reboot` (or `power plan reboot` to preview)."*
   - `... --dry-run` → parse error with hint: *"Use `plan` instead of `--dry-run` (e.g. `service/nginx plan restart`)."*
   - `... --apply` → parse error with hint: *"`--apply` is no longer needed; `plan` previews and `do` executes (e.g. `power.policy do awake`)."*

### Valid & Invalid Expression Examples

| Expression | Valid? | Semantics / Reason |
|---|---|---|
| `s2 service/nginx` | **Valid** | Read single keyed service (`system.service/nginx`). |
| `s2 service/nginx.status` | **Valid** | Read property `status` of `nginx`. |
| `s2 service/nginx plan restart` | **Valid (Preview)** | Single-target preview via `system.service/k.restart`. |
| `s2 service/nginx do restart` | **Valid (Live)** | Single-target live execution via `system.service/k.restart`. |
| `s2 service[nginx.service] do restart` | **Valid (Live)** | Lossless bracket selector for dotted key. |
| `s2 service.inventory where status=down plan start` | **Valid (Preview)** | Filtered selection preview; returns `SelectionActionReceipt` (`dry_run: true`). |
| `s2 service.inventory where status=down do start` | **Valid (Live)** | Executes bounded (`AllOrError(4_096)`), revalidated sequential starts; returns `SelectionActionReceipt`. |
| `s2 suggestions where installable=true plan install` | **Valid (Preview)** | Preview single compatible package transaction for matched installable suggestions. |
| `s2 suggestions where installable=true do install` | **Valid (Live)** | Executes single combined suggestion transaction (zero matches = safe no-op, 0 installer calls). |
| `s2 package.suggestion do install preview-jpeg` | **Valid (Live)** | Direct singleton action with explicit suggestion IDs (empty IDs rejected!). |
| `s2 package do refresh and upgrade` | **Valid (Live)** | Zone-3 same-subject sequential verb pipeline (`refresh`, then `upgrade`). |
| `s2 update plan check and install scope=security` | **Valid (Preview)** | Previews check + scoped whole-machine install pipeline. |
| `s2 update do install scope=security` | **Valid (Live)** | Executes whole-machine security update job (replaces `system.update.apply`). |
| `s2 updates where origin=security plan install` | **Valid (Preview)** | Previews candidate-pinned package subset update (APT/WUA; explicit refusal on non-proving managers). |
| `s2 power.policy plan awake` / `s2 power.policy do awake` | **Valid** | Replaces `set power.policy awake [--apply]` completely. |
| `s2 fleet/all service/nginx plan restart` | **Valid (Preview)** | Per-host fan-out; each verified peer runs preview independently. |
| `s2 fleet/all service.inventory where status=down plan start` | **Valid (Preview)** | Per-host selection evaluated independently on each peer. |
| `s2 service.inventory where id eq do` | **Valid (Read)** | `do` is a literal operand of `eq` in Zone 2, not the Zone-3 router. |
| `s2 service.inventory do restart` | **Invalid** | Unfiltered `PerItem` bulk mutation rejected fail-closed (`SelectionRequirement::FilterRequired`). |
| `s2 service.inventory where status=down select id do start` | **Invalid** | Projection (`select`) is disallowed before `plan`/`do`. |
| `s2 service.inventory orderby working_set_mb desc take 5 do restart` | **Invalid** | `orderby`/`take` disallowed in v1 (non-deterministic tie-breaking & drift). |
| `s2 fleet/all global service.inventory where status=down do start` | **Invalid** | `global` merge cannot feed a mutation; rejected before fan-out. |
| `s2 service.inventory watch do restart` | **Invalid** | Streams/watches cannot feed `do`. |
| `s2 service/nginx.status do restart` | **Invalid** | `status` is a scalar `Read` property, not an actionable subject. |
| `s2 package.suggestion do install` *(no IDs)* | **Invalid** | Explicit IDs required; use `suggestions where installable=true do install` for filtered selection. |
| `s2 run power.reboot` / `s2 service/nginx do restart --dry-run` | **Invalid** | Retired syntax; returns targeted hint pointing to `plan` / `do`. |

---

## F. Recommended Architecture

### Illustrative Rust Interfaces (`s2-spec` — Zero New Dependencies)

```rust
// crates/s2-spec/src/catalog/contracts.rs (illustrative)

/// Internal engine completeness / DoS bound for LinqR `AllOrError`.
/// Not a small business cap: high enough that ordinary hosts never hit it,
/// finite so selections can never silently truncate or OOM the daemon.
pub const SELECTION_COMPLETENESS_LIMIT: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetCardinality {
    /// Subject is a singleton resource (e.g. `system.power`, `system.update`, `system.session`).
    Singleton,
    /// Subject is a single keyed instance (e.g. `system.service/<key>`).
    KeyedItem,
    /// Subject is a bounded finite selection over an Inventory or Table.
    Selection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionRequirement {
    /// No filter required (e.g. `system.package.updates` where the entire table is the actionable set).
    FilterOptional,
    /// Explicit `where` predicate mandatory (e.g. `system.service.inventory`, `system.package.suggestion.inventory`).
    FilterRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStrategy {
    /// One native invocation directly on the singleton or single key.
    Direct,
    /// One combined native transaction consuming all selected identities (e.g. suggestion install, exact pkg update).
    SingleTransaction,
    /// Sequential per-item execution with pre-dispatch identity + predicate revalidation (e.g. filtered services).
    PerItemSequential,
}

/// Declared inside the owning ContextModule alongside its ResourceNodes.
/// Policy, elevation, and parameters remain owned by `action` (canonical Shape::Action node).
/// Execution mode (`plan` vs `do`) is universal — no per-binding `CommitMode` split.
#[derive(Clone, Copy, Debug)]
pub struct ActionBinding {
    /// Subject resource path (e.g. "system.service", "system.service.inventory", "system.power").
    pub subject: &'static str,
    /// Public verb after `plan` / `do` (e.g. "restart", "install", "reboot", "check", "awake").
    pub verb: &'static str,
    /// Accepted subject cardinality.
    pub cardinality: TargetCardinality,
    /// Canonical `Shape::Action` policy & contract node (e.g. "system.service/k.restart").
    pub action: &'static str,
    /// How selected items map to execution.
    pub strategy: ExecutionStrategy,
    /// Filter rule for `TargetCardinality::Selection`.
    pub selection: Option<SelectionRequirement>,
    /// Key columns extracted via LinqR KeyedSelection (composite keys supported).
    pub identity_columns: &'static [&'static str],
}
```

### Compile-Time Catalog Invariants (Checked in `s2-spec/src/catalog.rs`)

A `const _: () = { ... };` block in `catalog.rs` verifies at compile time that:
1. Every `ActionBinding.subject` and `ActionBinding.action` exists in `Catalog` and belongs to the same `ContextModule`.
2. Every `ActionBinding.action` has `Shape::Action` and `verbs == &[PolicyVerb::Run]`.
3. Every `TargetCardinality::Selection` binding points to a `subject` with `schema.is_some()` and has non-empty `identity_columns` that exist in the schema.
4. No `(subject, cardinality, verb)` tuple is duplicated across `Catalog::MODULES`.
5. Every `Shape::Action` node in `Catalog` has at least one `ActionBinding` (zero orphaned actions!).

### Command Tree & Unified Execution Flow (`s2-engine`)

```rust
// crates/s2-engine/src/lib.rs (illustrative additions to S2Command)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionMode {
    /// `plan`: always preview, zero side effects, allowed on HTTP GET.
    Plan,
    /// `do`: always execute live, HTTP POST only.
    Do,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionStep {
    pub verb: String,
    pub action_path: NamespacePath, // canonical target e.g. system.service/nginx.restart or system.update.install
    pub args: Vec<String>,
}

pub enum S2Command {
    // ... existing read / set / watch / batch / fleet variants (NamespaceRun DELETED) ...

    /// Direct singleton or single-keyed action pipeline:
    /// `<subject> <plan|do> <verb> [args] (and <verb> [args])*`
    ActionInvoke {
        subject: NamespacePath,
        mode: ActionMode,
        steps: Vec<ActionStep>,
    },

    /// Selection-driven action pipeline:
    /// `<inventory/table> [where ...] <plan|do> <verb> [args] (and <verb> [args])*`
    SelectAction {
        source: ResourcePath,       // e.g. system.service.inventory
        wire_query: WireQuery,      // validated: filter only (no select/take/skip/order/group/agg/distinct)
        mode: ActionMode,
        steps: Vec<ActionStep>,     // action_path is canonical template e.g. system.service/k.restart
    },
}
```

### LinqR 0.4.0 Integration Boundary

S² upgrades `Cargo.toml` from `linqr = "0.3.1"` to **`0.4.0`** (already released in sibling `LinqR` at `afc05d1`) and consumes `linqr-wire`’s `KeyedSelection<T>` directly:

| Responsibility | Authoritative Owner | Mechanism |
|---|---|---|
| Filter parsing, type checking, column permit enforcement, veil refusal | **LinqR (`linqr-wire 0.4.0`)** | `Permit<T>::keyed_snapshots(AllOrError(SELECTION_COMPLETENESS_LIMIT)).with_key_columns(binding.identity_columns).compile(&wire_query)` |
| Rejecting `select`, `take`, `skip`, `orderby`, `group_by`, `aggregate`, `distinct`, pagination on mutations | **LinqR (`WireDelivery::KeyedSnapshot` + S² `SelectAction` admission)** | `WireDelivery::KeyedSnapshot` rejects `take`/`skip`/`group_by`/`aggregate`/`distinct` and (without `.allow_ordering()`) rejects `orderby`; S² additionally rejects explicit `select` on `SelectAction`. |
| Capacity overflow without silent truncation | **LinqR (`AllOrError(4_096)`)** | Returns `WireError::SnapshotCapacityExceeded` if a pathological host snapshot exceeds `4_096` matched rows. |
| Per-item predicate drift revalidation before dispatch | **LinqR (`AuthorizedRule<T>::matches`)** | `selection.rule().matches(&fresh_row)` re-evaluates the exact compiled caller predicate against the freshly observed row right before dispatch. |
| Duplicate-identity rejection on source snapshots | **Proposed small LinqR upstream enhancement** *(10-line guard in S² until upstreamed)* | Propose `KeyedSelection::select_unique_entities(&self, source: &[T]) -> Result<Vec<(Vec<Scalar>, &T)>, WireExecError>` in `linqr-wire` (rejecting duplicate key tuples before returning, matching `KeyedView`’s uniqueness invariant without JSON serialization). |
| Action binding, cardinality, policy ceilings, elevation, native execution, rollback, receipts | **S² (`s2-spec` + `s2-engine` + OS adapters)** | `Catalog::bindings`, `CommandPlan`, `CapabilityPolicy`, `invoke_service`, `suggestions::install_selected`, `UpdatePlan`, `power_policy::execute`. |

### Authoritative Owner of Every Universal Guarantee

| Universal Guarantee | Single Authoritative Owner |
|---|---|
| Canonical addressing, monikers, selector parsing | `s2-spec::path::NamespacePath` + `s2-spec::Catalog` |
| Allowed `do` verbs, cardinality, execution strategy, commit mode | `s2-spec::Catalog` (`ActionBinding`) |
| Discovery (`describe`, MCP `s2_discover`, `capability.inventory`) | `s2-spec::discovery` + `s2-engine::context::meta` (derived from `Catalog::bindings` + `ProviderEvidence` + `CapabilityPolicy`) |
| Pre-acquisition AST validation & transport admissibility (GET, MCP, fleet) | `s2-engine::admission::CommandPlan` |
| Source read + action run + per-instance authorization & field permits | `s2-spec::CapabilityPolicy` + `linqr::Permit` + `s2-engine::context::execute` |
| Selection completeness, capacity cap, duplicate-key refusal, drift check | `linqr-wire 0.4.0` (`KeyedSelection`) + `s2-engine::select_exec` |
| Per-item vs single-transaction coordination & `SelectionActionReceipt` | `s2-engine::select_exec` |
| Outcome disposition & exit/error propagation (`action_failed`) | `s2-engine::outcome::Disposition` |
| Native feasibility, privilege, execution, postcondition readback | `s2-adapter-{linux,windows,freebsd}` behind narrow traits (`RuntimeAdapter`, `PackagesAdapter`, `power_policy::Provider`) |

---

## G. Operation Support Matrix

### Part 1 — All 21 Current `Shape::Action` Addresses

| Canonical Action Address | Recommended Subject | `plan`/`do` Verb | Cardinality | Strategy | Existing Impl | Required Changes | Native Limitations | Auth (Policy / Elevation) | Preview & Verification |
|---|---|---|---|---|---|---|---|---|---|
| `system.service/k.start` | `service/<k>` & `service.inventory` | `start` | KeyedItem, Selection (`FilterRequired`) | Direct; Selection (`PerItemSequential`) | `adapter/service.rs::invoke_service` | Add `ActionBinding` + selection coordinator with drift/dependency check | Shepherd cannot restart self; systemd/SCM/rc.d/OpenRC/runit all support start | `Run` (`Local`) + `Read` on inventory for selection; Admin | `plan`: impact plan; `do`: fresh post-state proof |
| `system.service/k.stop` | `service/<k>` & `service.inventory` | `stop` | KeyedItem, Selection (`FilterRequired`) | Direct; Selection (`PerItemSequential`) | `invoke_service` | Same as above + refuse stopping `s2`/`koi` via bulk selection | `can_stop=false` services refuse stop; Shepherd root service unsupported | Same | Impact blast radius; fresh post-state proof |
| `system.service/k.restart` | `service/<k>` & `service.inventory` | `restart` | KeyedItem, Selection (`FilterRequired`) | Direct; Selection (`PerItemSequential`) | `invoke_service` | Same as above; preserve restart semantics even when already `up` | Shepherd requires new main PID; self-restart routes to `substrate do restart` | Same | Impact plan; PID/convergence readback |
| `system.service/k.enable` | `service/<k>` & `service.inventory` | `enable` | KeyedItem, Selection (`FilterRequired`) | Direct; Selection (`PerItemSequential`) | `invoke_service` | Same as above | Guix Shepherd enable is runtime-only (does not edit boot config) | Same | `plan` preview; `ServiceStartupProof` readback |
| `system.service/k.disable` | `service/<k>` & `service.inventory` | `disable` | KeyedItem, Selection (`FilterRequired`) | Direct; Selection (`PerItemSequential`) | `invoke_service` | Same as above | Same Guix caveat | Same | `plan` preview; `ServiceStartupProof` readback |
| `system.session.lock` | `session` | `lock` | Singleton | Direct | `adapter.namespace_run` | Add `ActionBinding` | Active graphical session only; never locks arbitrary `session/<k>` | `Run` (`Local`); session user | `plan` preview; lock dispatch receipt |
| `system.substrate.restart` | `substrate` | `restart` | Singleton | Direct | `context/runtime.rs` + OS supervisor | Add `ActionBinding` | Requires registered managed service (systemd/OpenRC/runit/rc.d/Shepherd/Task) | `Run` (`Local`); Admin | `plan` preview; scheduled handoff receipt |
| `system.power.reboot` | `power` | `reboot` | Singleton | Direct | `context/power.rs::run_power` | Add `ActionBinding` (keep `delay=...` args) | Delayed scheduling via OS/PowerActionScheduler | `Run` (`Local`); Admin | `plan` preview; scheduled receipt |
| `system.power.shutdown` | `power` | `shutdown` | Singleton | Direct | `run_power` | Add `ActionBinding` | Same | `Run` (`Local`); Admin | `plan` preview; scheduled receipt |
| `system.power.suspend` | `power` | `suspend` | Singleton | Direct | `run_power` | Add `ActionBinding` | Only where `power.sleep.supported=true` | `Run` (`Local`) | `plan` preview; scheduled/dispatch receipt |
| `system.power.cancel` | `power` | `cancel` | Singleton | Direct | `run_power` | Add `ActionBinding` | Cancels pending local/OS transition | `Run` (`Local`); Admin | `plan` preview; cancelled receipt |
| `system.power.wake` | `power` | `wake` | Singleton | Direct | `execute_power_wake` | Add `ActionBinding` (keep explicit MAC/host arg) | UDP WoL cannot prove remote boot | `Run` (`Local`) | `plan` preview; packet-sent receipt |
| `system.power.policy.awake` *(replaces `set power.policy awake`)* | `power.policy` | `awake` | Singleton | Direct | `power_policy.rs::execute` | Promote from `Control` subcommand to `ActionBinding`; delete `OperationSelector::Subcommand` | Checkpoint saved for full rollback | `Run` (`Local`); Admin | `plan` shows sleep/lid/idle delta; `do` applies & saves checkpoint |
| `system.power.policy.restore` *(replaces `set power.policy restore`)* | `power.policy` | `restore` | Singleton | Direct | `power_policy.rs::execute` | Promote from `Control` subcommand to `ActionBinding` | Restores saved checkpoint cleanly | `Run` (`Local`); Admin | `plan` shows restoration delta; `do` restores & clears checkpoint |
| `system.package.suggestion.install` | `package.suggestion` (explicit IDs) & `suggestions` (`package.suggestion.inventory`) | `install` | Singleton (explicit IDs), Selection (`FilterRequired`) | Direct (IDs required!); Selection (`SingleTransaction`) | `suggestions.rs::install` | **Split empty-slice semantics** (`Selection::Explicit` only); verify all matched rows have `installable=true` & single compatible manager | Cannot span incompatible managers in one transaction; declarative OSes report non-installable | Combined policy (`suggestion.install` ∩ `package.install` ∩ `suggestion.inventory:Read`); Admin | `plan`: native transaction preview; `do`: post-install suggestion recheck |
| `system.package.refresh` | `package` | `refresh` | Singleton | Direct | `adapter.package_action` | Add `ActionBinding` | Unsupported on declarative NixOS/Guix | `Run` (`Local`); Admin | `plan` preview; metadata refresh receipt |
| `system.package.upgrade` | `package` | `upgrade` | Singleton *(manager-wide)* | Direct | `adapter.package_action` | Add `ActionBinding`; keep strictly distinct from selected `updates where ... do install` | Broad manager upgrade; unavailable on NixOS/Guix | `Run` (`Local`); Admin | `plan` preview; upgrade receipt |
| `system.package.install` | `package` | `install` | Singleton *(explicit pkg names)* | Direct | `adapter.package_action` | Add `ActionBinding` (keep validated package name args) | Imperative managers only | `Run` (`Local`); Admin | `plan` preview; install receipt |
| `system.package.remove` | `package` | `remove` | Singleton *(explicit pkg names)* | Direct | `adapter.package_action` | Add `ActionBinding` (keep validated package name args) | Imperative managers only | `Run` (`Local`); Admin | `plan` preview; remove receipt |
| `system.update.check` | `update` | `check` | Singleton | Direct | `adapter.system_update_check` | Add `ActionBinding` | Read-only refresh including firmware where supported | `Run` (`Local`) | `plan` preview; check receipt |
| `system.update.install` *(renamed from `system.update.apply`)* | `update` | `install` | Singleton | Direct | `update.rs::UpdatePlan` | Rename `system.update.apply` → `system.update.install`; keep `scope=... reboot=...` | `scope=security` exact only on APT & WUA; advisory review on 8 other providers | `Run` (`Local`); Admin | `plan`: `UpdatePlan` / `SecurityReview`; `do`: job snapshot |
| `system.clipboard.clear` | `clipboard` | `clear` | Singleton | Direct | `adapter.namespace_run` | Add `ActionBinding` | Requires active graphical session & clipboard provider | `Run` (`Local`, `Secret`) | `plan` preview; cleared receipt |
| `system.clock.sync` | `clock` | `sync` | Singleton | Direct | `adapter.namespace_run` | Add `ActionBinding` (optional NTP server arg) | Requires NTP client/timesyncd/chrony/w32time | `Run` (`Local`); Admin | `plan` preview; sync receipt |
| *(NEW)* `system.package.updates.install` | `updates` (`system.package.updates`) | `install` | Selection (`FilterOptional`) | `SingleTransaction` | **None yet** *(new native contract required)* | Add new `ActionBinding` + candidate-pinned `SelectedPackageUpdatePlan` port; **never** route to `package.upgrade` | **APT & WUA only** initially; Alpine, Arch, Void, Bluefin, FreeBSD, NixOS, Guix return `unsupported_backend` unless candidate pinning & dependency closure proof exist | `Run` (`Local`, bounded by `package.upgrade` & `package.updates:Read`); Admin | `plan`: exact `(manager, name, from_ver -> to_ver, deps)`; `do`: pre-dispatch revalidation + post-install version readback |

### Part 2 — Relevant `Shape::Control` Addresses (All 14 → 13 Pure Controls)

| Canonical Control Address | Keep `set` or Move to `plan`/`do`? | Rationale |
|---|---|---|
| `system.power.policy` | **Move to `plan`/`do`** (`power.policy plan\|do awake`, `power.policy plan\|do restore`) | `awake` and `restore` are stateful transactional operations with checkpoints and rollback, not scalar values. Deletes `OperationSelector::Subcommand` and `CommitMode::PreviewByDefaultApply`. |
| `system.host.name` | **Keep `set`** (`set hostname <name>`) | Pure scalar property assignment (`string`). |
| `system.clock.timezone` | **Keep `set`** (`set clock.timezone <tz>`) | Pure scalar property assignment (`timezone`). |
| `system.audio.{playback,recording}.{default,volume,muted}` (6 controls) | **Keep `set`** (`set playback.volume 0.5`, `set playback/<k>.muted true`) | Pure scalar/ref property assignments; keyed controls already work cleanly via `set`. |
| `system.appearance.{theme,background.image,background.color,foreground.color}` (4 controls) | **Keep `set`** | Pure scalar/enum/path/color property assignments. |
| `system.clipboard.content` | **Keep `set`** (`set clipboard.content ...` + stdin/file blob) | Binary/MIME payload assignment with CLI blob framing (`exec.rs:83-238`). |

---

## H. Safety and Failure Model

### 1. Which Transformations Preserve Actionable Identity?

| Query Clause | Preserves Identity for `do`? | Rule & Justification |
|---|---|---|
| `where <predicate>` | **YES** | Pure row-level subsetting over complete snapshot; predicate is retained as `AuthorizedRule<T>` for pre-dispatch drift revalidation. |
| `select <fields>` | **NO (Reject)** | Drops columns and creates a projected view; caller might hide identity or safety-relevant attributes. |
| `orderby` / `take` / `skip` | **NO in v1 (Reject)** | Non-deterministic tie-breaking and dynamic metrics (e.g. `working_set_mb`) make "top 5" drift between preview and live execution. Revisit only with explicit tie-breaker keys and bound plan snapshots. |
| `distinct` / `groupby` / `aggregate` | **NO (Reject)** | Destroys 1:1 row identity; produces synthetic summaries/groups. |
| `having` / relational joins | **NO in v1 (Reject)** | Cross-source predicates introduce dual-source drift and dual-source completeness requirements; revisit in v2 only after `KeyedSelection` supports join-snapshot proof. |
| `watch` / temporal windows | **NO (Reject)** | Streams are unbounded; S² must never silently wire an unbounded event stream into autonomous live mutations. |
| `fleet/all global` | **NO (Reject)** | Cross-host merges break per-host authority and atomic host scoping. |

### 2. Selection & Execution Failure Matrix

| Edge Case | Required Behavior |
|---|---|
| **Empty selection (complete observation, 0 matches)** | Return `SelectionActionReceipt` with `matched_count: 0`, `outcome: "no_change"`, `disposition: Complete`, **zero provider dispatch calls**. Never fall back to "all". |
| **Incomplete acquisition / provider error** | Fail closed with `S2Error::Adapter` / `CapabilityUnavailable` before any mutation. Incomplete data is **never** treated as an empty selection. |
| **Truncated / over-budget selection (`> 4_096`)** | `LinqR` `AllOrError(4_096)` fails the entire selection with `SnapshotCapacityExceeded` before any mutation. Never silently truncate a mutation. |
| **Duplicate or null identity key in source** | Fail closed before any mutation (`AmbiguousIdentity`). |
| **Composite keys (`PackageRecord`: manager + name + arch + origin)** | Declared in `ActionBinding.identity_columns`; all key columns must be filterable, projectable, and unveiled under the caller's `Permit`. |
| **Mixed eligibility in `SingleTransaction` (e.g. suggestion with `installable=false` or two incompatible managers)** | Reject the entire selection before calling the installer, reporting every ineligible/conflicting key explicitly. |
| **Per-instance policy denial on 1 of N selected keys** | Preflight checks `CapabilityPolicy::check` on EVERY bound key (`system.service/<k>.<verb>`) before dispatching target #1; deny the entire batch with zero effects if any target is unauthorized. |
| **Policy epoch change during sequential execution** | Recheck `CapabilityPolicy::check` + `policy_revision()` immediately before each item; abort remaining items on revocation and report completed + aborted receipts. |
| **Selection drift (row vanished, binary changed, or predicate no longer matches at item `k`)** | Re-observe item `k` and check `rule.matches(&fresh_row)` + identity fields (`binary_path` / `manager`+`candidate_version`). On drift: mark item `k` as `conflict` / `drift_detected`, stop sequential execution, preserve receipts `0..k`, mark `k+1..N` as `unattempted` (never silently add newly matching rows!). |
| **Partial failure at item `k` (`PerItemSequential`)** | Stop immediately (fail-fast), preserve receipts `0..k`, mark `k+1..N` as `unattempted`, set outer `disposition: Partial` (or `Failed` if 0 succeeded) so `action_failed() == true`. **Never** auto-retry and **never** imply automatic rollback unless the provider genuinely supports verified rollback. |
| **HTTP GET / MCP read-only / `--read-only` clamp** | `CommandPlan::visit` registers both `Resource(source, Read)` AND `Resource(action_template, Run)` (or `Read` if `dry_run=true`). HTTP GET rejects `mutates() == true` with `405`; read-only clamp rejects live `do` before acquiring the source. |
| **Fleet mixed-version peers** | Older peers without `do` return a clean parse error (`FleetFailureKind::ParseError`), never retried, reported in `failures` with `Disposition::Partial`/`Failed`. |

### 3. Admission Sequence (Guaranteed Zero Side Effects on Any Preflight Failure)

```text
1. Parse & syntax validation (context-aware `do`, reject disallowed query clauses & unfiltered PerItem)
2. CommandPlan::visit() (check batch size <= 128, reject `global` + `do`, reject watch + `do`)
3. CommandPlan::authorize() (check source Read, action template Run/Read, LAN mutation refusal, read_only clamp)
4. Acquire complete source snapshot (fail closed on provider error or partial coverage)
5. Compile & run LinqR KeyedSelection (check column permits, enforce AllOrError(4_096), reject duplicate/null keys)
6. Preflight ALL selected targets:
     - per-instance policy check (`system.service/<k>.<verb>`)
     - eligibility check (`installable=true`, non-self protection, dependency overlap check)
     - privilege / native plan construction (for `dry_run`: return full `SelectionActionReceipt` preview here!)
7. Live execution (only if `!dry_run`):
     - SingleTransaction: revalidate plan -> dispatch once -> postcondition readback
     - PerItemSequential: deterministic key sort -> for each target: recheck policy + re-observe + rule.matches() -> dispatch -> postcondition readback -> stop on failure/drift
```

---

## I. Validation Strategy

### 1. Automated Behavioral Contracts (Zero Live Host Mutations Required)

- **Parser & grammar tests (`s2-engine`):**
  - Table-driven parity across **all 21 action addresses** (`<subject> do <verb>`) + `power.policy do awake/restore`.
  - Adversarial tokenization: `service.inventory where id eq do`, `package do install do --dry-run`, quoted arguments, `service[nginx.service] do restart`, `then` / `also` batches, malformed `do` never falling back to a read.
  - Rejection matrix: `select`, `orderby`, `take`, `skip`, `distinct`, `groupby`, `aggregate`, `having`, `watch`, unfiltered `PerItem` inventory, retired `run` / `--dry-run` / `--apply`, `fleet/all global ... do`.
- **Selection & fault-injection suites (`FixtureAdapter` spy):**
  - **Suggestions:** 0 matches (0 installer calls!), 1 match, N matches deduplicating packages into 1 transaction, mixed `installable=false` rejected with 0 calls, duplicate IDs rejected, veiled/denied filter column rejected, over-limit `> 4_096` rejected, incomplete provider error rejected, mapping drift between preview and live rejected, omitted IDs on `package.suggestion do install` rejected.
  - **Services:** 1 of 3 keys policy-denied (0 dispatches!), drift injected before item #2 (item #1 receipt preserved, item #2 `drift_detected`, item #3 `unattempted`, `action_failed() == true`), dispatch failure at item #2 (zero retries!), policy revoked mid-batch, `s2`/`koi` self-protection on bulk stop.
  - **Package updates:** candidate version drift between plan and dispatch rejected with 0 installs; unsupported providers (Alpine, Void, FreeBSD, NixOS, Guix, Arch, Bluefin) return `unsupported_backend` rather than falling back to `package.upgrade`.
- **Transport & fleet parity:**
  - Identical `action_failed()` / `Disposition` / JSON schema across CLI, HTTP GET (405 on live `do`, 200 on preview), HTTP POST, stdio MCP, HTTP MCP, and fleet (initiator preview + remote peer + mixed-version peer returning parse error + read-only clamp).
- **Permanent architecture guardrails (`crates/s2-engine/tests/architecture_boundaries.rs`):**
  - Every `Shape::Action` in `Catalog` has at least one `ActionBinding` (no orphan actions).
  - Every `ActionBinding` resolves its `subject`, `action`, and `identity_columns` in `Catalog` / LinqR `Schema`.
  - Every `TargetCardinality::Selection` binding uses `SELECTION_COMPLETENESS_LIMIT` (`AllOrError(4_096)`) and declares non-empty `identity_columns` present in its LinqR schema.
  - Zero remaining references to retired `S2Command::NamespaceRun`, `parse_namespace_run`, `OperationSelector::Subcommand`, `CommitMode::PreviewByDefaultApply`, or `system.update.apply`.
  - `s2-fleet/src/member.rs` broker allowlists reject all live `ActionInvoke` (`ActionMode::Do`) and `SelectAction` (`ActionMode::Do`) commands.
  - Zero ad-hoc `plan`/`do` verb tables in `linq_parser/`, `s2-cli/`, or `s2-web/`.

### 2. Automatic Inheritance for Future Providers

When a future provider adds a new actionable resource (e.g. `system.container.inventory` + `system.container/k.restart`):
1. Declare the `Inventory`, `Action`, and `ActionBinding` in its `ContextModule`.
2. Implement the narrow native observe/dispatch/verify trait.
3. Add fixture conformance cases.

It **automatically inherits** `do` parsing, `KeyedSelection` filtering/bounds/duplicate-rejection, `CommandPlan` admission, `CapabilityPolicy` + `Permit` enforcement, `describe` & MCP discovery, preview-by-default bulk execution, `SelectionActionReceipt` + `Disposition` framing, HTTP GET rejection, and CLI rendering—with **zero edits** to parser, MCP, HTTP, fleet, or generic CLI renderers.

---

## J. Implementation Roadmap (Ablative Greenfield Cutover)

### Dependency-Ordered Work Packages

| WP | Objective & Ownership | Key Files | Reuse / Delete | Complexity & Risk | Verification Gate |
|---|---|---|---|---|---|
| **WP-SA0** | **Upgrade S² to `LinqR 0.4.0`** (`Cargo.toml`, `Cargo.lock`). Validate `KeyedSelection<T>` + `AllOrError` compilation. | `Cargo.toml`, `Cargo.lock`, `s2-engine/src/context/mod.rs` | Reuse `KeyedSelection<T>`, `AllOrError(4_096)`; zero custom S² selection compiler. | Small / Low | Full workspace + minimal engine + history + 4-target builds green on `LinqR 0.4.0`. |
| **WP-SA1** | **Catalog `ActionBinding` model, unified `install` verb & discovery** (`s2-spec`). Add `ActionBinding`, `TargetCardinality`, `ExecutionStrategy`, `SelectionRequirement`, `SELECTION_COMPLETENESS_LIMIT`; bind all actions including `power.policy.awake/restore` & `system.update.install` (replacing `system.update.apply`); unify `discovery.rs` verbs & `DescribeNamespace` actions. | `s2-spec/src/catalog.rs`, `catalog/contracts.rs`, `context/*.rs`, `discovery.rs`, `s2-engine/tests/architecture_boundaries.rs` | Reuse `Catalog` const-checks; **delete** `discovery.rs:259` prefix-scan hack, `OperationSelector::Subcommand`, `CommitMode::PreviewByDefaultApply`, and `system.update.apply`. | Medium / Low | All actions compile-checked; cold `describe` & MCP `s2_discover` expose declared vs supported vs permitted actions. |
| **WP-SA2** | **4-Zone parser (`plan`/`do` router + Zone-3 `and`), `CommandPlan` admission, & direct invocations** (`s2-engine`). Replace `NamespaceRun` with `ActionInvoke` + `SelectAction` (`ActionMode::{Plan, Do}`, `Vec<ActionStep>`), wire `CommandPlan`, eliminate `preview()` string surgery, execute all direct bindings + `power.policy` + same-subject `and` pipelines; emit corrective hints for retired `run`, `--dry-run`, `--apply`. | `linq_parser/{mod,namespace,pipeline_parse}.rs`, `admission.rs`, `context/mod.rs`, `fleet_exec.rs`, `s2-fleet/src/member.rs` | Reuse `CommandPlan`, `invoke_service`, `power_policy`, `UpdatePlan`, `suggestions`. **Delete** `parse_namespace_run`, `S2Command::NamespaceRun`, `is_dry_run_flag`, and `commit_preview`. | Medium / Medium | Direct parity table across all actions + Zone-3 `and` pipelines + literal `do`/`plan` + dotted bracket keys + HTTP GET 405 (`Do`) / 200 (`Plan`) + MCP + fleet. |
| **WP-SA3** | **Selection execution coordinator & Reference Impl #1: `suggestions where ... plan|do install`** (`s2-engine`, `s2-spec`). Add `SelectionActionReceipt`, split `suggestions.rs` empty-slice footgun (`Selection::Explicit` only), enforce `AllOrError(4_096)` + duplicate-key refusal. | `s2-spec/src/report.rs`, `s2-engine/src/select_exec.rs` *(new)*, `suggestions.rs`, `outcome.rs`, `s2-cli/src/render/` | Reuse `LinqR 0.4.0` `KeyedSelection` + `Disposition`. **Delete** implicit all-eligible empty-IDs behavior. | Medium / Medium | Full suggestion fault matrix (0 matches, mixed eligibility, duplicates, drift, over-limit, denied column = 0 installer calls). |
| **WP-SA4** | **Reference Impl #2: Filtered services (`service.inventory where ... plan|do <verb>`)** (`s2-engine`). Wire `PerItemSequential` (and per-item Zone-3 `and` chaining) with per-key policy preflight, deterministic key order, pre-dispatch identity + `rule.matches()` drift check, dependency-conflict guard, and `s2`/`koi` self-protection. | `select_exec.rs`, `context/runtime.rs`, `adapter/service.rs` | Reuse `invoke_service` & `plan_service_impact`. | Medium / High | Spy tests for preflight denial, mid-batch drift, partial failure, policy revocation, zero auto-retry, self-protection. |
| **WP-SA5** | **Ablative client, UI, CLI, & documentation cutover** (`s2-web/ui/app.js`, `s2-cli/`, `docs/`, tests). Migrate all 13 `app.js` `run` emitters, CLI setup/help/render hints, `MANIFEST.md`, `STANDARD.md`, `HOWTO.md`, and audit zero remaining `run ` / `--apply` / `--dry-run` / `update.apply` symbols or docs. | `s2-web/ui/app.js`, `s2-cli/src/`, `docs/`, `crates/s2-engine/tests/architecture_boundaries.rs` | **Delete** all legacy `run` / `--dry-run` / `--apply` / `update.apply` references & tests. | Medium / Medium | `node --check app.js`, all CLI/HTTP/MCP/fleet/doc link tests green; zero stale symbol matches. |
| **WP-SA6** | **Candidate-pinned `updates where ... plan|do install` (APT + WUA first)** (`s2-engine`, `s2-adapter-linux`, `s2-adapter-windows`). New native `SelectedPackageUpdatePlan` contract binding `(manager, name, arch, origin, installed_ver -> candidate_ver)`, disclosing dependency closure, revalidating pre-dispatch, and returning `unsupported_backend` on all non-proving managers. | `s2-engine/src/adapter/platform/packages.rs`, `s2-adapter-linux/src/packages/`, `s2-adapter-windows/src/packages/` | Reuse `apt_security.py` and `security.ps1` verification patterns. Never route to `package.upgrade`. | High / High | Offline APT + WUA drift/dependency/hold tests + live `plan` verification on APT & Windows; explicit refusal on Alpine/Void/FreeBSD/NixOS/Guix. |

### Why `suggestions where installable=true plan|do install` Is the Best First Selection Reference Implementation

1. **Immediate real-world motivation:** It is the exact friction point that triggered this review and fixes a genuine latent safety bug (`F01`: empty IDs meaning "install all").
2. **Lowest blast radius, highest architectural proof:** It exercises the entire vertical stack—4-zone `plan`/`do` parsing, `LinqR 0.4.0` `KeyedSelection<T>`, combined multi-source authorization (`suggestion.install` ∩ `package.install` ∩ `suggestion.inventory:Read`), `AllOrError(4_096)`, `SingleTransaction` deduplication, `SelectionActionReceipt`, and post-install readback—without yet taking on multi-service dependency graphs or APT/WUA candidate-pinning complexity.
3. **Cleanly separates WP-SA3 from WP-SA4 (per-item services) and WP-SA6 (new native package-update contract):** Each stage proves one new execution strategy (`Direct` → `SingleTransaction` → `PerItemSequential` → `CandidatePinnedUpdate`) behind an independent review gate, allowing safe stop/rollback between waves.

---

## K. Locked Architectural and Product Decisions (28 December 2026)

All architectural and product decisions are finalized for greenfield ablative execution:

1. **4-Zone Grammar & Honest `plan` vs `do` Router:**
   - Every S² command follows `[Scope] [Subject / Selection] <Stage / Router> [Sink: as <format>]`.
   - **`plan`** always previews (zero side effects, HTTP `GET` allowed); **`do`** always executes (HTTP `POST` only).
   - Retire `--apply`, `--dry-run`, `run`, `OperationSelector::Subcommand`, and `CommitMode::PreviewByDefaultApply` completely (with helpful parse-error hints).
2. **Zone-3 `and` Same-Subject Pipelines & Read-Only Post-Processors:**
   - Inside Zone 2 (`where`), `and` is strictly boolean filter conjunction.
   - Inside Zone 3 (`plan` / `do`), `and` chains sequential verbs on the same subject (`package do refresh and upgrade`, `update do check and install scope=security`; per-item on selections).
   - Pure stream/data post-processors (`duck`, `gate`, `preroll`, `as mp4`, `as json`) remain strictly read-only stages in Zone 3/4, never conflated with `do` (`Run` permissions).
3. **Unified `install` Verb Across Updates & Suggestions:**
   - Rename `system.update.apply` → `system.update.install` (`update plan|do install [scope=...] [reboot=...]`).
   - Use `install` uniformly on `updates where ... plan|do install` and `suggestions where ... plan|do install`.
4. **`power.policy` Promotion to Actions:**
   - Replace `set power.policy awake/restore` with `power.policy plan|do awake` and `power.policy plan|do restore`; `set` is strictly scalar/blob property assignment.
5. **Ablative Greenfield Cutover (Zero Back-Compat Shims):**
   - Delete `run`, `parse_namespace_run`, `S2Command::NamespaceRun`, `OperationSelector::Subcommand`, `CommitMode::PreviewByDefaultApply`, and `system.update.apply` cleanly; migrate all 13 `s2-web/ui/app.js` emitters, CLI, and docs together.
6. **No Artificial Small `max_targets` Business Caps:**
   - Drop low caps (`32`/`64`/`128`). Use a single internal `LinqR::AllOrError(4_096)` completeness/DoS ceiling (`SELECTION_COMPLETENESS_LIMIT`), relying on `SelectionRequirement::FilterRequired`, explicit `plan` vs `do`, and `CapabilityPolicy`/`Permit` for blast-radius control.
7. **Evidence-Resolved Invariants:**
   - Fixed `SelectionActionReceipt` envelope for `SelectAction` regardless of match count (0, 1, or N).
   - `fleet/all global ... do` rejected fail-closed before fan-out (fleet mutations are strictly `per_host`).
   - Upgrade to `LinqR 0.4.0` and reuse `KeyedSelection<T>` + `AllOrError` + `AuthorizedRule::matches`.
   - `setup` remains a CLI host-bootstrap workflow outside the query/action grammar.
   - Broad `package.upgrade` fallback for `updates where ... do install` is permanently forbidden; non-proving managers return `unsupported_backend`.
