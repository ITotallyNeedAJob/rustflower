# rustflower

A Rust Java decompiler with a built-in **signature sanitizer**.

Status: **in progress**. The class file reader, bytecode decoder, CFG-aware
expression lowering, control-flow structuring, and Java printer are
implemented, as are the descriptor/signature grammar, erasure checks, and
signature analyzer.
`rustflower decompile testapp/build/classes/java/main --out <dir>` produces
source for the `testapp` corpus that recompiles with javac and behaves like the
original classes. Known gaps: generic types are recovered conservatively (some
casts stay raw/unchecked), compiler-generated iterator temporaries are kept as
local variables, and `try`/`catch`/`finally` reconstruction and the clean CLI
policy are still to come.

`testapp/` is a Gradle 9 / Java 21 project whose classes are rich in generic
metadata. Its `poison` task writes deliberately corrupted copies into
`build/poisoned`, and `smokePoisoned` confirms those classes still run — the JVM
ignores `Signature`, so repair cannot change runtime semantics.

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
| `testapp` | Gradle corpus generator + Signature poisoner |

`reference/vineflower` is a local, read-only reference checkout. See
[REFERENCE.md](REFERENCE.md) before using it.

## Corpus check

`tools/verify_corpus.sh` decompiles a jar and compiles **every emitted file on
its own** against the original jar, which is the strict version of the
"output recompiles" bar:

```bash
JAVA_HOME=/path/to/jdk21 tools/verify_corpus.sh commons-lang3-3.13.0.jar
```

Current result on `org.apache.commons:commons-lang3:3.13.0` (242 source files,
one per top-level class, nested classes included in their enclosing file):

| Revision | Files | Fully compiling | javac errors |
|---|---|---|---|
| `main` before the CFG/printing work | 242 | 76 | 2448 |
| CFG lowering branch | 242 | 150 | 459 |
| `main` now | 242 | **186** | **175** |

Remaining known gaps, in rough order of impact:

1. Multi-block conditional values. A `boolean`/ternary value whose branches
   span basic blocks (e.g. `ch < 32 || ch > 126`) can collapse into an empty
   `if` and lose the `return`/store entirely — this is what makes
   `SystemUtils` and parts of `CharUtils` fail, and it is the single largest
   remaining defect.
2. `try`/`catch`/`finally` reconstruction: checked exceptions thrown by
   re-emitted calls are not always re-caught, so methods report
   "unreported exception ... must be caught or declared to be thrown".
3. Generic inference at call sites: some reconstructions need explicit type
   witnesses (`cannot infer type arguments`).
4. A few hostile shapes (`generated constructor for an anonymous class that also
   captures locals`) still print an incomplete parameter list.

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
