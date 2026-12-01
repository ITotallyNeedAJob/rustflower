# rustflower test app

A small Java 21 Gradle project whose classes are deliberately rich in generic
metadata. It is the corpus for the sanitizer and decompiler.

## Why these classes

- `Generic` — bounded type parameters (`T extends Comparable<T> & Serializable`),
  nested wildcards (`Map<String, List<? extends T>>`), a method type parameter,
  and an inner class producing the dot-suffix signature form.
- `Widget` — a record, so javac emits four correlated Signature attributes
  (record component, field, accessor, constructor) that can be desynchronized.
- `Main` — runnable ground truth.

## Tasks

```powershell
.\gradlew build           # compile + run JUnit tests
.\gradlew run             # run testapp.Main
.\gradlew poison          # write corrupted copies to build/poisoned
.\gradlew smokePoisoned   # run Main against the poisoned classes
```

`smokePoisoned` is the key control: it proves the JVM ignores `Signature`, so
any repair we perform cannot change runtime semantics.

The poisoner uses four deterministic strategies (unbound type variable, erasure
mismatch, truncation, and desync by mutating only the last signature). The
Gradle wrapper was copied from a local checkout and pins Gradle 9.1.0.
