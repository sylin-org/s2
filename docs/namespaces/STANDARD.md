# Resource addressing standard

A resource has one canonical `system.*` address. That address identifies its owner, declared shape, value type and policy rule. The [Catalog](../../crates/s2-spec/src/catalog.rs) composes declarations from ten independent [contexts](../../crates/s2-spec/src/context/). The [manifest](MANIFEST.md) lists every declared address.

## Who owns each name

| Context | Heads beneath `system` | Nested monikers |
| --- | --- | --- |
| Host | `host` | `hostname` → `host.name`, `card` → `host.card`, `doctor` → `host.audit` |
| Compute | `compute` | `cpu` → `compute.cpu`, `gpu` → `compute.gpu`, `memory` → `compute.memory` |
| Storage | `storage` | — |
| Device | `device` | — |
| Runtime | `process`, `service`, `session`, `substrate` | — |
| Network | `network`, `peer` | `socket` → `network.socket` |
| Power | `power`, `thermal` | `battery` → `power.battery` |
| Packages | `package`, `update` | `suggestions` for `package.suggestion.inventory`, `updates` for `package.updates` |
| Desktop | `audio`, `display`, `console`, `appearance`, `clipboard`, `clock` | `playback` → `audio.playback`, `recording` → `audio.recording` |
| Meta | `capability`, `condition`, `metric`, `diagnostics`, `events` | — |

In commands, omit `system.` or replace a listed nested prefix with its moniker. Preserve the suffix. For example, `system.audio.playback.volume`, `audio.playback.volume` and `playback.volume` select one control. Storage uses `storage.volume` and `storage.volume.inventory`. A structural prefix need not support a read.

The two scopes are `this` and `fleet/<target>`. Omitting the scope addresses this host. `fleet/all` fans out to peers. Scope names, command verbs, first-level heads and the twelve monikers are disjoint. An unknown name fails before dispatch. Corrective suggestions never execute.

## Shapes and supported operations

| Shape | Contract | Example |
| --- | --- | --- |
| Root | One summary or object per host | `service` |
| Inventory | Rows with identities | `service.inventory` |
| Table | Rows without a general point lookup guarantee | `thermal.readings` |
| Read | One property or result | `host.uptime` |
| Control | Read or assign a value | `plan set playback.volume 0.4` |
| Action | Invoke an operation | `session plan lock` |
| Stream | Subscribe to a source | `watch events take 2 within 5s` |

The catalog declares verbs independently of shape. A watch contract supplies the source, keying and cadence. Action bindings specify the subject, public verb, target cardinality, and execution strategy. Each action node owns the permission, elevation and parameter contract. Check `describe` for the actual fields, parameters and supported watch behavior. A typed summary may support projection, but a row filter never implicitly selects a summary's inventory.

## Actions on selected rows

An invocation has an optional scope, a subject with an optional `where` filter, `plan` or `do` followed by one or more actions, and an optional `as` output format. Use `and` inside a predicate for conjunction. After the action router it chains verbs on the same subject. Use `then` between full commands. For scalar and blob assignments use `plan set` to preview and `set` to write.

Only a filter can precede an action on an inventory. Projection, sorting, pagination, grouping, aggregation, watches and global fleet merges cannot feed actions. Service and suggestion selections require a filter. A complete observation with zero matches returns `no_change`. An incomplete observation, an ambiguous identity or more than 4,096 matches prevents execution.

A selection always returns the same `selection_action_receipt` shape on successful admission and preflight, including one match. The counts refer to targets. Inspect `items` for step results and `transaction_receipt` for a shared installation. A failed or changed service stops the sequence. Earlier effects remain in place.

A pending update is identified by the ordered tuple `manager`, `name`, `arch`, `origin`. Empty optional dimensions retain their positions in the JSON array encoded in the item key. The target also pins the installed and available versions. `updates plan install` allows an optional filter. Selected installs require inventory read permission and the narrower of the selected install and package upgrade grants. Providers must prove the native candidate set and its dependencies before execution. See [install specific pending updates](../HOWTO.md#install-specific-pending-updates).

## Keys and projections

For an inventory `R.inventory`, use `R[key]` for the item and `R[key].member` for a declared member. For example, `service[Spooler].dependencies` is a table belonging to one service. An uncomplicated key also works as `service/Spooler`. Use brackets for IDs containing dots and quote the argument in shells that expand brackets. Copy the exact ID from the source, including case. Do not combine selector styles or embed a selector in the structured `resource` field.

A projection can omit the ID column. The watch still reconciles complete snapshots using the declared identity. Separate arrivals on an event stream remain separate events. A cursor belongs to its query, sort and caller.

## Policy and evidence

The canonical node is the policy key, including the `/k` template where declared. A bound instance can further restrict access. A derived answer must satisfy the relevant grants on its inputs. Check source access before acquisition and apply a scoped LinqR permit before filtering, projection or aggregation. Never broaden a grant by changing a spelling or output format.

A descriptor identifies the provider and the caller's availability. Distinguish a known empty collection from missing evidence, missing hardware or a denied operation. Keep unavailable reasons and previous observations separate from current values. See the [security model](../../SECURITY.md).

## Adding a resource

1. Declare the node in the owning context. Supply a summary, shape, explicit verbs, value type, sensitivity and defaults. Declare the provider dependency, feature, setup links and presentation hints alongside the node. Use a watch contract for subscriptions and an operation slice for modes that need distinct parameters or commit rules. Bind the typed schema and permitted tool together for queryable rows.
2. Implement the [engine handler](../../crates/s2-engine/src/context/) and focused [adapter contract](../../crates/s2-engine/src/adapter/platform/). Supply a fixture and an honest unavailable path for unsupported systems.
3. Update the manifest and examples. Test the public parser, allowed and denied callers, and a real entry point. For a watch, prove cancellation and last-subscriber teardown.
4. Run the [architecture suite](../../crates/s2-engine/tests/architecture_boundaries.rs) and [verification gates](../../CONTRIBUTING.md#verification).
