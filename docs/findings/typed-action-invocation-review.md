# S² architecture review request — typed actions with `do`

**Proposal for evaluation, 28 December 2026.** This document describes a language change. The current binary rejects `do`. No parser, policy, adapter or deployment change is included.

## Decision requested

Should S² make `subject do verb [arguments]` the public form of invocation for singletons, keyed items and selections? I recommend yes. Declare acceptable verbs on the **semantic resource and its target shape**. Keep each existing action address as the authority for permissions, arguments, native dispatch and receipt semantics. A Rust row type alone cannot tell us which operation is valid.

The operator's examples, with previews added for review, are the design tests.

```sh
s2 service/nginx do restart --dry-run
s2 service.inventory where id=nginx do restart --dry-run
s2 package.suggestion.inventory where installable=true do install --dry-run
s2 package.updates do update --dry-run
s2 update do check --dry-run
```

The first two should ultimately reach the same service lifecycle for a matching service. A missing explicit key should return `not_found`. A complete filter with no matches should return `no_change`. The fourth example requires a new provider guarantee. It must never expand silently to a general upgrade.

## Evidence from the current implementation

Investigated the working tree based on `09e8f46c7515c44333363aa52dd028e3af44c5a0`, including uncommitted modernization work. Local Windows CLI and read-only stdio MCP probes used the 0.5.0 release with SHA-256 `84667a12d48241eb6ba2ce9d15086f21013b6ccb5ce5996b1348641a4e3d770e`. The commit alone does not reproduce this build. The following are observations, separate from the proposed contract.

| Local probe, omitting `s2` and CLI `--json` | Observed result |
|---|---|
| `service`, `service/Spooler`, `service.inventory where id=Spooler` | Summary, keyed namespace read, and one-row query respectively. Filtering the summary by `id` failed. |
| `service[Spooler]`, `service/Spooler.status`, `service/Spooler.dependencies` | Brackets normalized to `system.service/Spooler`. The two members resolved to a property and a table. |
| `service.inventory where name=Spooler` | Unknown field. The service schema exposes `id` and `display_name`. Playback exposes `is_default`. |
| `service.inventory/Spooler`, `service/nginx.service`, `service[nginx.service]` | The first two failed to parse. The bracketed dotted key parsed and returned `not_found` on this machine. |
| `describe service.inventory` | Read-only inventory listing `start`, `stop`, `restart`, `enable`, `disable`. This describes keyed operations. |
| `describe package.suggestion.inventory`, `describe package.suggestion.install` | The inventory had no listed verbs. The separate action published an `install` operation and optional IDs. |
| `describe package.inventory`, `describe package.updates` | Same fields. Inventory supports point lookup. Updates is a table with no point lookup. |
| `run service/Spooler.restart --dry-run`, `run update.check --dry-run` | Both CLI and MCP returned previews. Service result kind was `mutation`, update kind was `namespace_receipt`. |
| `service/Spooler do restart --dry-run`, `service.inventory where id=Spooler do restart --dry-run`, `package.suggestion.inventory where installable=true do install --dry-run`, `update do check --dry-run` | All four failed to parse on CLI and MCP. The MCP tool returned `isError=true`. |
| `package.updates do update --dry-run`, `run package.upgrade sample --dry-run` | CLI rejected `do`. The existing upgrade operation rejected a package argument. |
| `service.inventory where id eq do`, `run package.install do --dry-run` | Both already parse. The word `do` can be data. A global token split would break valid inputs. |

The local installable suggestion query was empty. The install-all behavior below is established by source and fixtures. No live service action or package transaction was used to infer it.

### Where the model already exists

- **Addressing.** [The namespace standard](../namespaces/STANDARD.md#keys-and-projections) documents both selectors. [The path parser](../../crates/s2-spec/src/path.rs#L70) splits slash keys at the first dot, normalizes simple bracket keys to slash form and preserves bracketed dotted keys. [Catalog resolution](../../crates/s2-spec/src/catalog.rs#L344) maps a keyed item to its inventory and checks `/k.member` for declared actions. Use `service/nginx` in examples. Preserve lossless dotted keys. Quoting a slash selector does not remove dot ambiguity.
- **Three distinct notions of verb.** [ResourceNode](../../crates/s2-spec/src/catalog.rs#L20) holds policy verbs and optional [operation metadata](../../crates/s2-spec/src/catalog/contracts.rs#L72). [Domain discovery](../../crates/s2-spec/src/discovery.rs#L259) derives inventory verbs from keyed child actions. Elsewhere its verbs come from policy capabilities. [ServiceVerb](../../crates/s2-spec/src/receipt.rs#L9) is a native lifecycle vocabulary. These are related but not interchangeable. `access=ro` on a list with restart in its description is consistent with separately authorized actions.
- **Two paths through the grammar.** A [bare address](../../crates/s2-engine/src/linq_parser/mod.rs#L591) already supports trailing `describe` and `watch`. [An unkeyed inventory](../../crates/s2-engine/src/linq_parser/namespace.rs#L27) enters the typed query path. Keyed items and many other shapes take the namespace path. [Explicit run](../../crates/s2-engine/src/linq_parser/namespace.rs#L322) creates `NamespaceRun`. Neither read branch binds a terminal action.
- **Rows do not grant authority.** [Package declarations](../../crates/s2-spec/src/context/packages.rs#L48) use `PackageRecord` for both installed inventory and pending updates. A package ID, provider name, architecture, origin and candidate version can all affect execution. The [runtime declarations](../../crates/s2-spec/src/context/runtime.rs#L17) give services five keyed actions, processes none, and `session.lock` only active-session scope. The [desktop controls](../../crates/s2-spec/src/context/desktop.rs#L185) use writes for volume and mute. Inferring verbs from a string field, a row struct or a common prefix would overstate support.

## Proposed binding model

An invocation binds a **subject, operation and argument list**. The subject identifies a singleton, one exact key, or a finite selection on a declared resource. The catalog defines which operation names accept that subject and how the subject supplies their targets. Include the canonical action address, supported cardinality, identity requirements and execution strategy. Reference the existing action for parameters, commit mode, permission, elevation and result contract. Do not create another registry of strings in the parser.

For instance, `service/nginx do restart` binds one key to `system.service/k.restart`. The filtered service selection binds the same operation once per verified key. Suggestion installation binds many suggestion IDs to one package transaction. The operation `update do check` needs no prior status read. A host's ability to execute a declared action and the caller's permission to use it remain separate from the type's vocabulary.

### Coverage of the current 21 action addresses

This is a proposed mapping of the [manifest](../namespaces/MANIFEST.md), not a list of executed commands. The columns group alternatives. Existing action arguments still apply.

| Proposed subject | Names after `do` | Addresses covered | Scope |
|---|---|---:|---|
| `service/<key>` | `start`, `stop`, `restart`, `enable`, `disable` | 5 | Single keyed service. A filtered inventory is a distinct execution mode. |
| `session`, `substrate` | `lock`, `restart` respectively | 2 | Active session or registered daemon. Neither implies arbitrary session or service selection. |
| `power` | `reboot`, `shutdown`, `suspend`, `cancel`, `wake` | 5 | Retain scheduling, cancellation and explicit wake target rules. |
| `package` | `refresh`, `upgrade`, `install`, `remove` | 4 | Manager-wide refresh and upgrade. Install and remove still take explicit package names. |
| `package.suggestion` | `install` | 1 | Explicit feature IDs. Express all eligible suggestions with the filtered inventory form below. |
| `update` | `check`, `apply` | 2 | Keep the existing track, scope, job and reboot contracts. |
| `clipboard`, `clock` | `clear`, `sync` respectively | 2 | Preserve existing arguments and privacy policy. |

**Recommendation on `run`.** It can be replaced in the public language once these bindings have equivalent coverage. Keep the internal run effect and the existing policy addresses. For direct operations, bind to the existing typed run command without manufacturing or re-parsing command text. Keep `set` for property writes and `watch` for subscriptions. Do not add `do set`, arbitrary shell callbacks, or an alias for each native tool. Migrate generated commands, clients and documentation together before retiring the spelling. Mixed-version peers must report unsupported syntax without retrying a mutation.

### Three selection cases require different guarantees

**1. Package suggestions — first implementation.** Resolve the caller's typed predicate on the destination's current suggestion inventory. Require every selected item to be installable and identify exactly one current suggestion. A mixed selection should fail explicitly before any package action. Use the existing `manager`, feature ID and package identity to detect a mapping change. Combine compatible packages using the [current resolver and readback](../../crates/s2-engine/src/suggestions.rs#L9). Reject unsupported combinations. Show matched IDs and native packages in the receipt.

The existing direct action treats an omitted ID list as **all installable suggestions**. An empty result passed to that function as an empty list could install everything. Model explicit all-eligible intent separately from a selected set. A verified empty selection must return without calling the installer. Missing, incomplete or unauthorized evidence is never an empty success. In the new grammar, require explicit IDs after `package.suggestion do install` or the explicit selection `package.suggestion.inventory where installable=true do install`. This deliberate change to omission semantics needs a migration test.

**2. Services — keyed first, filtered second.** Reuse [the runtime handler](../../crates/s2-engine/src/context/runtime.rs#L254) and [service lifecycle](../../crates/s2-engine/src/adapter/service.rs#L146). Retain single-key receipts. For a selected set, preflight every key, permission, service identity and known dependency conflict before dispatch. Revalidate target identity and continued predicate membership before each effect. Never add rows which started matching later. Begin with an explicit predicate for live multi-service operations. Reject ambiguous order or overlapping impacts until a safe plan is available. Execute sequentially in a declared deterministic order. Stop on failure or drift, preserve completed receipts and mark unattempted targets. Do not imply rollback. A restart must preserve restart semantics even if the service is already up.

**3. Package updates — new native contract.** Keep `package.updates do update` as a design target. The [current validator](../../crates/s2-engine/src/context/packages.rs#L20) accepts no arguments for `package.upgrade`. Current paths include [APT general upgrade](../../crates/s2-adapter-linux/src/packages.rs#L1628), [WinGet upgrade all](../../crates/s2-adapter-windows/src/packages.rs#L507) and [FreeBSD pkg upgrade](../../crates/s2-adapter-freebsd/src/packages.rs#L412). A row selection cannot safely be translated into those actions, even if today's query appears to select every row. Require a provider plan bound to the selected manager, identity, installed version, origin, architecture and candidate version where applicable. Disclose dependency effects. Refuse unrelated changes or an unprovable scope. Revalidate the plan before execution. Only enable the verb for providers that can establish this guarantee. Keep broad `package do upgrade` and scoped `update do apply` distinct.

## Implementation constraints and evaluation criteria

1. **Recognize the operator in context.** Bind it once at the end of a resource selection within one [command clause](../../crates/s2-engine/src/linq_parser/mod.rs#L320). Preserve literal operands, quoted text, resource keys, `then`, `also`, `this` and fleet scope. A malformed action must fail admission before earlier clauses run. Do not reinterpret unsuccessful action parses as reads. Keep `do` outside LinqR's read-only wire contract.
2. **Represent selection explicitly.** A selection invocation must carry a validated source query and declared action binding in the command tree. It cannot travel as a read or be inferred from rendered JSON. [Existing presentation](../../crates/s2-engine/src/context/mod.rs#L218) produces projections, groups, pages and scalars. None of those response objects can authorize an action.
3. **Start with predicates.** For a first release accept a complete, bounded filtered set on explicitly supported sources. Reject user projection, paging, ordering, `skip`, `take`, aggregation, `distinct`, joins, `having`, global merges and watches as mutation inputs. These remain valid wherever currently supported for reads. Revisit ordered subsets only after defining stable tie-breaking and drift behavior. Reuse the pinned `linqr-wire 0.3.1` permit compiler and `matching_keys` as [S² already does](../../crates/s2-engine/src/context/mod.rs#L325). That API checks key access and fails on overflow, but preserves repeated values. Require unique, unambiguous identities in the source. Check provider completeness separately. [Keyed watch selection](../../crates/s2-engine/src/watch/inventory.rs#L14) is another existing precedent. Never silently truncate a mutation.
4. **Admit before observing.** [CommandPlan](../../crates/s2-engine/src/admission.rs#L33) must see the read and intended action before execution. Authorize the source and canonical action template before acquisition, compile against the caller's field permit, then check every [bound key](../../crates/s2-spec/src/policy.rs#L351) before the first dispatch. Recheck permissions on use. Preserve the [combined suggestion policy](../../crates/s2-spec/src/policy.rs#L538). An installable row is provider evidence, never a grant. Preview must remain independently authorized and effect-free. A fresh live command evaluates current data. If operators must approve exactly the previewed set, define an explicit plan identity and expiry rather than assuming separate commands share state.
5. **Preserve transport boundaries.** Test [GET rejection of live effects](../../crates/s2-web/src/routes/query.rs#L493), POST, both [MCP transports](../../crates/s2-engine/src/mcp.rs#L304), CLI status, read-only clamps and [nested outcome propagation](../../crates/s2-engine/src/outcome.rs#L90). Keep structured resource queries read-only. Check [fleet preview conversion](../../crates/s2-engine/src/admission.rs#L220), [local member routing and global merge](../../crates/s2-engine/src/fleet_exec.rs#L33), [verified transport classification](../../crates/s2-fleet/src/trust.rs#L15) and security-preview deadlines. Evaluate a fleet selection independently on each authorized host. No cross-host transaction or replay.
6. **Publish from one declaration.** Derive allowed action names for both keyed and inventory discovery from the same bindings. Expose scope, cardinality and preview support. Distinguish declared, provider-supported and caller-permitted operations. Check [the Console's generated commands](../../crates/s2-web/ui/app.js#L1620), [setup](../../crates/s2-node/src/setup.rs#L312), CLI examples, MCP help and manifest tests. Preserve [the catalog invariant](../../crates/s2-engine/tests/architecture_boundaries.rs#L72) that run permission belongs to action nodes.

## Review gates

| Stage | Demonstration required before moving on |
|---|---|
| Direct binding | Table-driven comparison across all 21 current action addresses. Test slash and dotted keys, argument handling, commit modes, invalid verbs, literal `do` and identical policy effects. Include cold discovery without invoking a provider. |
| Suggestions | Synthetic nonempty fixture, real preview, zero matches, stale or changed mapping, duplicate IDs, missing permissions, inaccessible filter, incomplete input and over-budget selection. Every rejected case produces zero installer calls. A successful selection installs deduplicated packages in one compatible transaction. |
| Services | Deny one key among several, inject drift before dispatch and failure after one success. Verify zero effects on preflight failure, per-target receipts after partial execution and no automatic retry. |
| Fleet and clients | Compare CLI, HTTP and MCP results. Exercise initiator, peer, mixed-version, timeout, read-only and policy-change cases. Reject a global selection before fan-out. |
| Exact updates | A provider must demonstrate candidate binding and independent readback, including a change between planning and dispatch. Exclude any provider unable to prove scope. |

**Questions for the architecture reviewer.** Should a single-item invocation and an explicitly filtered selection share a receipt envelope when exactly one row matches? Should live bulk actions require a bound preview, or should a separate live command evaluate the predicate afresh? Which providers can prove exact package update scope? These choices affect public behavior and need answers before enabling the corresponding live operations.
