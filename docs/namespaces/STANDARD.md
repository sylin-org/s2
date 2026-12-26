# S² namespace standard

**Accepted design B · Function-oriented resources**

This is the naming and review standard for new work. The [runtime manifest](MANIFEST.md) applies it to S². The [review](README.md) lists the breaking changes and decisions still open. See [usage and implementation boundaries](USAGE.md) for the current build.

## The rule a user should be able to learn once

**Dots navigate meaning. A slash selects identity. An inventory enumerates instances.**

| Question | Playback | Battery |
| --- | --- | --- |
| What is the current state on this host? | `playback` | `battery` |
| What is the convenient answer? | `playback.volume` | `battery.charge` |
| Which instances were observed? | `playback.inventory` | `battery.inventory` |
| What do we know about this one? | `playback/dac-0` | `battery/pack-0` |
| What is its particular value? | `playback/dac-0.volume` | `battery/pack-0.charge` |
| How does S² answer that question? | `describe playback.volume` | `describe battery.charge` |

Use `system.audio.playback` and `system.audio.recording` for endpoint roles. Use `system.power.battery` for the logical battery subsystem. Omit a generic `device` level when the function identifies the resource. A line input qualifies as recording equipment. Speakers, headphones and virtual outputs can all provide playback.

### Addressing

1. A canonical path begins with `system.`. Use stable, lower-case English segments and `snake_case` for a compound concept. Prefer a domain noun or function, then a property, relation or operation. Keep implementation names, providers, OS version numbers and wire formats out of resource names.
2. A moniker names an exact canonical prefix. Expand the first token once. Preserve the tail, instance identity, query and requested verb. `playback.volume`, `audio.playback.volume` and `system.audio.playback.volume` identify the same property. Reject ambiguous or unregistered spellings. A moniker cannot apply a filter, change a default, silently change direction or grant permission.
3. Give the family one name. Never change its plurality to get an instance, default or list. Use `.inventory` for the enumeration of that family. Do not add `.inventory/<id>` as a second spelling. Plural nouns remain useful for distinct data sets such as events, reasons and pending updates.
4. Use `/<id>` on the resource. A key is opaque and case-preserving. It is never an array position inferred by the client. A keyed request must resolve exactly one instance in the requested family and direction or fail. Never substitute the default when an explicit ID disappears.
5. A selector belongs to the resource immediately before it. Only one instance selection per path in this revision. Relationships return references or named tables. Resolve a second resource through its own path.
6. Separate target scope from resource identity. In `fleet/all battery/pack-0.charge` each member resolves the key locally. An ID from one host has no authority on another. Preserve host identity in all results and errors.

**Key encoding.** Safe slash keys use letters, digits, underscore, hyphen and colon. Dots in a slash expression introduce members. Use the existing bracket syntax for literal dotted keys, e.g. `condition[thermal.pressure].severity` or `service[demo.service].restart`. Preserve the key as a separate typed field through parsing, policy, logging and wire transport. Render dotted keys with brackets for a lossless round trip. Quote the argument in shells that expand brackets. Providers with names containing whitespace, brackets, slashes or other unsafe characters need a safe opaque ID and a separate display name. Reject mixed selectors and ambiguous decodings. No string splitting after URI decoding into a typed command.

## What each kind promises

| Kind | Result before filtering | Behavior |
| --- | --- | --- |
| Resource | One logical snapshot per responding host | Include simple properties and permitted inventory when requested in full. Expose inventory completeness. Keep the resource addressable with zero instances. |
| Property | One typed value, possibly unknown | A boolean returns a boolean or null. Put reasons in details. Every numeric property declares its unit or scale. |
| Reference | One ID or null | Declare the target family. Validate membership and direction on writes. |
| Inventory | Zero or more instance records | Declare a key, lifetime, record type, available columns and completeness. Query independently with LinqR. |
| Table | Zero or more related records | History, diagnostics and relations may lack persistent identity. Never invent an ID to allow selection. |
| Action | Plan or receipt, sometimes a job reference | Use an imperative verb under the object it affects. Execute only through `run`. Declare arguments, side effects, privilege and dry-run behavior. |
| Stream | A bounded or live sequence | Declare frame schema, cadence, cost, supported formats and termination behavior. Subscribe through `watch`. |

`describe` returns the contract. `get` or a bare readable path returns an observation. `set` assigns a writable property or reference. `run` requests an operation. `watch` subscribes only where declared. Reads must never start a mutation, live recording or indefinite stream. A parent read must never implicitly read clipboard contents, files, microphone samples or screen pixels. Request sensitive payloads explicitly.

A resource read with `where` or `select` presents a single summary record to LinqR on each host. Inventory is a child relation. An unprojected full snapshot can include it without multiplying summary rows. Projecting a scalar may skip enumeration if the answer is independently supported. Costly or protected children report coverage or a link where authorized. Their omission must never look like a confirmed empty list.

```sh
s2 fleet/all battery where supported=true and present=false
s2 fleet/all battery.inventory where 'health<80' select id,health
s2 playback.inventory where connected select id,name
s2 set playback.default dac-0 --dry-run
s2 watch playback/dac-0.spectrum take 3
```

After filtering, a host can contribute zero summary rows. Keep the per-host outcome even then. Preserve per-host versus global ordering, limits, aggregation, skips and failures. A denied host, unsupported feature or failed query cannot silently become a successful empty inventory.

## Default and aggregate accessors

Every convenience property declares one resolution rule. The number of installed devices alone never determines that rule.

| Rule | Example | Required behavior |
| --- | --- | --- |
| Direct | `power.external.online` | Return the host signal with provenance. |
| Default | `recording.muted` | Follow the current OS-selected input. If none is selected, report that reason. |
| Primary | `display.width` | Use the explicitly reported primary monitor. |
| Unique | `battery.cycles` | Return the value only when one pack is established. Multiple packs need an explicit key. |
| Aggregate | `battery.charge` | Declare the formula, denominator, required coverage and handling of incompatible units. |
| Explicit only | `service/demo.restart` | The operation requires an ID even if only one service exists. |

Resolve defaults against a coherent observation. A write must identify the concrete target in the preview and receipt. Revalidate the binding before executing. If the target changed, stop and request a fresh plan. Do not broadcast unkeyed writes. A watch following the OS default must disclose a binding change. A keyed watch must report loss of its selected endpoint. Never switch it to a different endpoint.

### Shared vocabulary

| Name | Meaning |
| --- | --- |
| `supported` | Positive evidence that the platform or hardware supports the named function. State the subject explicitly. |
| `present` | At least one relevant physical or logical instance is present now. |
| `available` | The function can currently be used in the observed session. Caller authorization is separate. |
| `enabled` | Configuration allows operation. |
| `active` | Operation is in progress. Define what is measured. An open capture stream and audible input are different facts. |
| `connected` | The instance has a reported connection. |
| `default` | Reference to the selected instance. |
| `count` | Total of the declared population. Requires complete evidence. |
| `state` | A domain-specific enum with documented transitions or meanings. |
| `health` | A named assessment with a declared method and unit. Avoid equating charge and health. |

Expose only properties with a meaningful definition and an honest provider. A registered descriptor describes the software implementation. It cannot establish hardware presence. OS capability, current session, provider availability and caller permission remain independent axes.

### Evidence and units

Keep payloads typed and small. In `--details` expose applicability, observation status, source, observed time, confidence, stable reason, unit, relevant limitations and completeness. Scope evidence to each fact. Do not leak protected observations, native identifiers or raw logs through metadata.

| Situation | Value | Explanation |
| --- | --- | --- |
| Confirmed empty bay | `present=false`, `count=0` | Charge is inapplicable. |
| Provider failed to bind | `present=null`, `count=null` | Presence is unknown. Record the failed provider as a limitation. |
| One pack seen, second slot unreadable | `present=true`, `count=null` | At least one observed. Total is unresolved. |
| Empty battery still installed | `present=true`, `charge=0` | Zero is measured and meaningful. |
| Unauthorized request | Typed denial | Do not report absence, lack of hardware support or a measurement. |

Keep reported, derived, stale and conflicting evidence distinguishable. Only an explicit and scoped observation supports a negative. Keep missing information visible to predicates. `present=false` must exclude unknowns. Invalid, stale or conflicting readings cannot drive an affirmative readiness decision. A past observation needs an age. Never infer current battery occupancy from a boot log alone.

### Evidence contract

Use one vocabulary across the manifest. Registration establishes a contract. Caller policy decides access. Evidence describes what a provider actually established for this fact. Keep those decisions independent. A resource can be readable and report absence. Leave hardware and session flags null when no provider established them.

1. A cold catalog entry starts at `declared` with unknown confidence unless a specific boundary applies. A registration timestamp records the catalog assessment only. An explicit detailed inventory may sample authorized, passive sources. Never start a stream or perform an action to populate a catalog.
2. Scope `basis`, `source`, `confidence` and `observed_at_ms` to one answer. For table answers preserve the original evidence through filtering and projection. A filter that returns zero rows says nothing about physical absence. Do not promote driver advertisements to working encoders, connected endpoints to activity, or firmware declarations to installed devices.
3. Use `high` for direct evidence of that specific fact, `medium` for an inference or a provider claim, `low` for a weak hint, and `unknown` for no conclusion. Confidence is qualitative. An observed negative requires an explicit source.
4. Keep `last_known` separate from current values and out of readiness decisions. Use source timestamps in Unix milliseconds. Clock corrections can make boot journal timestamps unreliable. Preserve their origin and avoid assuming a precise elapsed time. Never retain keyed activity, sensitive content, raw logs or caller-specific payloads in shared history.
5. Test unsupported, permission denied, unavailable, empty, positive, negative and ambiguous cases as applicable. Cover both cold and detailed reads and verify that a remote caller cannot learn protected observations.

For new scalar paths declare percentage as 0–100, ratios as 0–1, durations in seconds, UTC timestamps with explicit precision, energy in Wh, power in W and temperature in °C. Preserve the units of existing typed row schemas until an explicit schema revision converts them. Document conversion before applying filters. Keep raw facts, interpreted conditions and workload decisions independently queryable, backed by the same observation.

### Gap explanations and optional remediation

Extend the existing `capability.inventory` row and the individual detailed observation together. Keep stable reason codes independent of localized wording. Declare a gap only for a known boundary or inconclusive observation. A declared service, a zero-row filter, or a conclusive absence by itself does not indicate a fault.

Evaluate policy before sampling a source or associating an optional feature. For a denied request suppress prior signals, package links and suggested actions. A missing provider on one operating system cannot establish physical absence. Avoid assuming that a package can solve firmware or driver problems.

Keep explanations and optional steps as data. Never pass returned text to a command parser. Resolve package feature IDs again on the target through the normal review and preview workflow. Additional drive or codec probes require a direct request. Keep live captures, writes, package transactions and policy edits out of catalog reads.

## Contract and enforcement

The future manifest must provide the following for each node. The [proposal](MANIFEST.md) is a naming review, with existing schemas referenced by type.

- Canonical path, parent, kind, summary, monikers and one example.
- Cardinality, ID scope and lifetime, result type, fields, nullability, units and reference target.
- Supported verbs, parameters, resolution rule, selector behavior, freshness and watch behavior.
- Policy identity per verb, contributing identities, sensitivity, platform prerequisites, availability reasons and setup hints.
- LinqR schema and supported clauses, wire identity, allowed transports and revision.

Resolve names once, before dispatch. Evaluate policy for the canonical operation, actual selected resource and all contributing inputs. Use the strictest applicable grant per verb. Check every branch in a batch. Enforce caller ring, local-only restrictions, explicit policies, read-only mode and locks after normalization. Parent projections, references, event payloads and derived observations may not disclose restricted children.

Generate or verify parser registrations, `describe`, `capabilities`, LinqR, wire schemas, web controls, MCP discovery, fleet allowlists, help and policy from the same contract. Transport may restrict an operation further. For example, MCP can reject a live watch while returning an authorized streaming hint. A different transport must never change the resource's meaning.

## Review checklist for every future change

1. Name the real-world function and write the resource, property, inventory and keyed examples that apply. Explain any missing form.
2. Check every proposed name against monikers, command words, scopes, core domains and media shorthand. Prove expansion is unique and idempotent.
3. Demonstrate no instances, one, many, incomplete enumeration, hot removal, missing default, dotted key and an unauthorized caller. Include a deliberately wrong-family selector.
4. Test read, write, run and stream separately. Compare canonical, moniker and keyed policy outcomes, including inherited overrides and composed requests.
5. Compare local, HTTP, MCP, LinqR, watch and fleet results where supported. Check rejected combinations, schema discovery, filters, typed nulls and mixed-version peers.
6. Update the manifest, migration record, adapter evidence and user examples in the same change. No hidden spellings, undocumented handler paths or temporary compatibility aliases.
