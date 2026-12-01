# rustflower

A Rust Java decompiler with a built-in **signature sanitizer**.

Status: **scaffolded**. The crate layout exists and compiles; no decompilation
passes are implemented yet.

## Goals

1. Strict + lenient class file reading (never panic on hostile input).
2. A typed descriptor/generic-signature grammar with erasure verification.
3. A stage-0 sanitizer that detects and strips/repairs malformed `Signature`
   attributes before any decompilation happens.
4. A hybrid control-flow structurer: pattern matching for common shapes,
   Relooper-style fallback for irreducible CFGs produced by obfuscators.
5. Java source output that recompiles.

## Layout

| Crate | Purpose |
|---|---|
| `jvm-codec` | Class file reader, constant pool, modified UTF-8 |
| `jvm-descriptor` | Descriptor/signature grammar, erasure, verification |
| `poison` | Sanitizer, repair policies, diagnostic reports |
| `jvm-ir` | Bytecode IR, CFG, stack/local dataflow |
| `jvm-structure` | Statement graph, loop/switch/if/try reconstruction |
| `jvm-print` | Java AST and pretty printer |
| `cli` | `sigclean` / `rustflower` binaries |

`reference/vineflower` is a local, read-only reference checkout. See
[REFERENCE.md](REFERENCE.md) before using it.

## Build

```powershell
cargo build --workspace
```

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

## Contributing

Contributions are welcome. Please keep changes focused on one crate or pass,
and add a regression test (or a corpus sample) for any behavior change.

Note that the obfuscator reconstructions referenced in [REFERENCE.md](REFERENCE.md)
are local test generators only. Do not commit their code or any derived code.
