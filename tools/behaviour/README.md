# Behaviour harness

Compiling is not correctness. This harness exercises 32 deterministic
commons-lang3 calls so a decompiler that *compiles* but drops statements is
caught.

```bash
# baseline: the real library
javac -cp commons-lang3-3.13.0.jar -d cls Harness3.java
java -cp cls:commons-lang3-3.13.0.jar Harness3 > baseline.txt

# candidate: the decompiled tree, no jar fallback, so a class that failed to
# compile shows up as "ERR" instead of silently using the original
java -cp cls:<decompiled-classes> Harness3 > candidate.txt
diff baseline.txt candidate.txt
```

The classes used here were chosen because rustflower, Vineflower and Fernflower
all emitted them, so the comparison is like-for-like. Numbers from the last run
are in `../../COMPARISON.md`.
