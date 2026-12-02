#!/usr/bin/env bash
# Decompile a jar (or a directory of .class files) and check how many of the
# emitted .java files compile *on their own* against the original jar.
#
#   tools/verify_corpus.sh <jar-or-classdir> [output-dir]
#
# Requires: cargo, javac (17+). Exits 0 when every file compiles.
set -uo pipefail

javac=${JAVAC:-${JAVA_HOME:+$JAVA_HOME/bin/javac}}
javac=${javac:-javac}
"$javac" -version >/dev/null 2>&1 || { echo "javac not found; set JAVA_HOME or JAVAC" >&2; exit 1; }

input=${1:?usage: verify_corpus.sh <jar-or-classdir> [output-dir]}
out=${2:-target/verify}
jar=""
classes="$input"

if [[ -f "$input" && "$input" == *.jar ]]; then
    jar=$input
    classes=$out/classes
    rm -rf "$classes" && mkdir -p "$classes"
    (cd "$classes" && unzip -q "$jar")
fi

cargo build --release --quiet --bin rustflower || exit 1
rm -rf "$out/src"
./target/release/rustflower decompile "$classes" --out "$out/src" >/dev/null || exit 1

worklist=$(find "$out/src" -name '*.java' | sort)
total=$(printf '%s\n' "$worklist" | wc -l)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

clean=0
: > "$out/failures.txt"
while IFS= read -r file; do
    mkdir -p "$scratch/out"
    cp=${jar:-$classes}
    if "$javac" -nowarn -proc:none -d "$scratch/out" -cp "$cp" "$file" 2>"$scratch/err"; then
        clean=$((clean + 1))
    else
        printf '%s\n' "$file" >> "$out/failures.txt"
        head -3 "$scratch/err" >> "$out/failures.txt"
    fi
done <<< "$worklist"

printf 'files=%d clean=%d failing=%d\n' "$total" "$clean" "$((total - clean))"
[[ $clean -eq $total ]]
