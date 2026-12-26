# S² resource guide

Start with the question you want to answer.

| Task | Where to look |
| --- | --- |
| Find a resource, inspect its evidence or follow changes | [Usage](USAGE.md) |
| Understand the difference between a summary, a row and a control | [Addressing standard](STANDARD.md) |
| Find the canonical address, return type and declared permissions | [Resource manifest](MANIFEST.md) |
| Build a structured client | [HTTP and wire reference](../CODEC.md) |
| Determine why two callers see different fields | [Access and discovery](../../SECURITY.md#query-access-and-discovery) |

The manifest covers all ten bounded contexts in [s2-spec](../../crates/s2-spec/src/context/). `s2 describe` reports the local contract. `s2 capability.inventory` adds evidence about this host, its current session and the caller. A declared resource can be unavailable on a particular machine.
