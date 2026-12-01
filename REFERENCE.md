# Reference material policy

## Vineflower

- Source: https://github.com/Vineflower/vineflower.git
- Pinned commit: `b8273988af850e8cfb234ca08d129058502b032f` (Release 1.12.0, 2026-04-28)
- License: Apache License 2.0 (see `reference/vineflower/LICENSE.md`)

Vineflower is used as a **specification and differential-testing oracle**, not
as code to translate. If any code is ever copied or adapted, this project must
carry the Apache-2.0 license and attribution notices required by section 4.

`reference/vineflower/ARCHITECTURE.md` documents the pipeline this project is
following:

    bytecode -> instruction sequence -> CFG -> statement graph (dom/postdom)
             -> SSA / SSAU stack-var simplification -> refinement -> Java writing

Key classes to consult when implementing each stage:
`StructMethod#parseBytecode`, `ControlFlowGraph`, `DomHelper`,
`FastExtendedPostdominanceHelper`, `FinallyProcessor`, `ExprProcessor`,
`SSAConstructorSparseEx`, `StackVarsProcessor`, `ClassWriter`.

## Obfuscator sources (local, outside this repo)

- `C:\Users\admin\Desktop\workspace\ZelixKlassMaster-27`
- `C:\Users\admin\Desktop\workspace\qprotect-src`

These are community reconstructions of decompiled commercial software. They are
**test-case generators only**. Do not copy their implementation into this
project, and do not touch license/auth code. Their value is that they can be
built locally and run over clean generic-heavy class files to produce paired
clean/obfuscated samples with ground truth.

Notable findings:
- QProtect does not touch `Signature` attributes at all.
- ZKM rewrites generic signatures during renaming via
  `SignatureAttribute.remapSignature`, using a lenient `parseSignatureTree`
  that counts `<`/`>` rather than matching nesting. Malformed signatures in
  real jars are most likely renaming collateral damage.
