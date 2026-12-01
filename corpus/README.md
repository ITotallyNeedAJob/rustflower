# Corpus

Paired clean/obfuscated samples live here.

Planned structure:

    corpus/
      clean/        javac-compiled classes (Java 8/11/17/21)
      zkm/          same classes processed by ZelixKlassMaster
      qprotect/     same classes processed by QProtect
      poisoned/     deliberately corrupted Signature attributes

The generated files are ignored by git; only this README is tracked.
