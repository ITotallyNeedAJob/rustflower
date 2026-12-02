#!/usr/bin/env python3
"""Score one or more decompilers on a jar: per-file javac, same-version jar on
the classpath.

    tools/score_jar.py <jar> <tool>[,<tool>...]

A file counts as clean only when it compiles *on its own* -- compiling the whole
tree lets one bad file abort the batch and hides where the failures are.

Tools are given as `rust` (this repo's binary), `vine` (Vineflower) and `fern`
(Fernflower); set VINEFLOWER_JAR / FERNFLOWER_JAR to point at the jars.
"""

import concurrent.futures
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile

JAVA_HOME = os.environ.get("JAVA_HOME", "/opt/rf/tools/jdk-21.0.13.1+2")
JAVAC = os.environ.get("JAVAC", os.path.join(JAVA_HOME, "bin", "javac"))
JAVA = os.environ.get("JAVA", os.path.join(JAVA_HOME, "bin", "java"))
RUSTFLOWER = os.environ.get(
    "RUSTFLOWER", "/home/user/rustflower/target/release/rustflower"
)
VINEFLOWER = os.environ.get("VINEFLOWER_JAR", "/tmp/corpus/vineflower.jar")
FERNFLOWER = os.environ.get("FERNFLOWER_JAR", "/tmp/corpus/windup-fernflower.jar")
SCRATCH = os.environ.get("SCRATCH", "/tmp/score-jars")


def extract(jar, target):
    if os.path.isdir(target):
        shutil.rmtree(target)
    os.makedirs(target)
    with zipfile.ZipFile(jar) as archive:
        archive.extractall(target)


def decompile(tool, classes, out, jar):
    if os.path.isdir(out):
        shutil.rmtree(out)
    os.makedirs(out, exist_ok=True)
    if tool == "rust":
        command = [RUSTFLOWER, "decompile", classes, "--out", out]
    elif tool == "vine":
        command = [JAVA, "-jar", VINEFLOWER, "-dgs=1", classes, out]
    elif tool == "fern":
        # This build ships no Main-Class; invoke the console decompiler.
        # Fernflower only reads archives, and this 2017 build cannot parse a
        # `module-info.class`, so feed it a repacked archive without one.
        archive = os.path.join(SCRATCH, os.path.basename(out) + "-input.zip")
        with zipfile.ZipFile(archive, "w") as packed:
            for root, _, names in os.walk(classes):
                for name in names:
                    if name == "module-info.class" or "META-INF" in root:
                        continue
                    path = os.path.join(root, name)
                    packed.write(path, os.path.relpath(path, classes))
        command = [
            JAVA,
            "-cp",
            FERNFLOWER,
            "org.jetbrains.java.decompiler.main.decompiler.ConsoleDecompiler",
            "-dgs=1",
            archive,
            out,
        ]
    else:
        raise SystemExit(f"unknown tool {tool}")
    subprocess.run(command, capture_output=True, text=True)
    # Fernflower writes a jar of sources into the output directory rather than
    # a tree of files; unpack it so every tool is scored the same way.
    if not any(name.endswith(".java") for _, _, names in os.walk(out) for name in names):
        for name in os.listdir(out):
            if name.endswith((".jar", ".zip")):
                with zipfile.ZipFile(os.path.join(out, name)) as archive:
                    archive.extractall(out)
                break


def score(out, jar):
    files = [os.path.join(root, name) for root, _, names in os.walk(out) for name in names if name.endswith(".java")]
    scratch = tempfile.mkdtemp(prefix="javac-")

    def check(path):
        target = os.path.join(scratch, str(abs(hash(path)) % 10**9))
        os.makedirs(target, exist_ok=True)
        run = subprocess.run(
            [JAVAC, "-nowarn", "-proc:none", "-d", target, "-cp", jar, path],
            capture_output=True,
            text=True,
        )
        shutil.rmtree(target, ignore_errors=True)
        return path, sum(1 for line in run.stderr.splitlines() if ": error:" in line)

    with concurrent.futures.ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as pool:
        results = list(pool.map(check, files))
    shutil.rmtree(scratch, ignore_errors=True)
    clean = [path for path, errors in results if errors == 0]
    failing = [(path, errors) for path, errors in results if errors]
    return len(files), len(clean), len(failing), sum(errors for _, errors in failing), results


def main():
    if len(sys.argv) < 3:
        raise SystemExit(__doc__)
    jar = sys.argv[1]
    tools = sys.argv[2].split(",")
    name = os.path.basename(jar).removesuffix(".jar")
    classes = os.path.join(SCRATCH, name, "classes")
    extract(jar, classes)
    print(f"{name}: {len([f for f in os.listdir(classes)])} top-level entries")
    for tool in tools:
        out = os.path.join(SCRATCH, name, tool)
        decompile(tool, classes, out, jar)
        total, clean, bad, errors, _ = score(out, jar)
        print(
            f"  {tool:5} files={total:4} clean={clean:4} ({100 * clean / max(total, 1):5.1f}%) "
            f"failing={bad:4} errors={errors:5}"
        )


if __name__ == "__main__":
    main()
