# Vision

An operator should be able to ask which service owns a listening socket, see how the answer was obtained and preview a change without first learning three operating systems' process tools.

S² exposes typed observations through one [Catalog](docs/namespaces/MANIFEST.md). The same resource address works in a shell, a program and an assistant. A fleet request adds a target. A watch adds time. Neither should change the meaning of a field.

## Principles

- **Show the evidence.** An absent battery, a blocked sensor and a measured zero carry different information. Preserve the distinction through reports and aggregates.
- **Respect the caller.** Discovery, predicates, results and streams follow the same [policy](SECURITY.md). A masked field must not become a way to test a secret.
- **Keep observation proportional to demand.** A one-shot read ends when it answers. Shared watches and media sessions stop when the last subscriber leaves.
- **Keep native differences visible.** Each adapter reports its backend and limits. The ten [contexts](docs/namespaces/STANDARD.md) define the shared vocabulary.

## Prelude

The 0.x releases belong to S²:Prelude, the period before 1.0. Pin the release when embedding the engine or automating operations. A change to grammar, schema or policy should have one documented meaning and a test at the public boundary.

## Graduating to 1.0

The stability commitment starts when the CLI grammar, v2 resource envelope, MCP schemas and Rust interfaces can be supported across the 1.x series. That requires stable LinqR contracts, consistent member authorization and reproducible builds for all three operating systems. [Contributors](CONTRIBUTING.md) can help by turning a real operator question into a small, repeatable fixture.
