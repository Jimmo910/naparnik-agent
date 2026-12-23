#!/usr/bin/env bash
# Script-level tests of the release scripts: release-version.sh, release-build.sh, release-smoke.sh, release_pack.py
# and notices.py. Linux and macOS, about half a minute; a step of scripts/check.sh --part quality.
#   bash scripts/tests/release_test.sh
# Everything lives in one temp dir: a git repo with a copy of the scripts and fake cargo, rustup, rustc, mingw, clang
# and wine. The fake cargo "builds" shell scripts that print `naparnik <version> (<commit>, <target>)` with the version
# and commit they were built with; its messages carry the reviewed package lists of notices/graphs.
# At the end the temp dir goes to the Trash (macOS); elsewhere it stays in the system's temp directory.
set -uo pipefail

source_repo="$(cd "$(dirname "$0")/../.." && pwd)"
T="$(mktemp -d "${TMPDIR:-/tmp}/release-test.XXXXXX")"
T="$(cd "$T" && pwd -P)"
export FAKE_ROOT="$T"
mkdir -p "$T/bin" "$T/tmp"
fails=0
passes=0
ok() { echo "ok   $1"; passes=$((passes + 1)); }
bad() { echo "FAIL $1" >&2; fails=$((fails + 1)); }
expect() { # expect NAME COMMAND...: the command succeeds
    local name="$1"
    shift
    if "$@"; then ok "$name"; else bad "$name"; fi
}

# ---- fakes on PATH ----
cat > "$T/bin/cargo" << 'EOF'
#!/usr/bin/env bash
[[ "$1" == build ]] || exit 0
if [[ "$*" == *smoke-mock-server* ]]; then
    mkdir -p "$CARGO_TARGET_DIR/debug"
    cat > "$CARGO_TARGET_DIR/debug/smoke-mock-server" << 'MOCK'
#!/bin/sh
echo "http://127.0.0.1:9/"
i=0
while [ ! -e "$1" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
exit 0
MOCK
    chmod 755 "$CARGO_TARGET_DIR/debug/smoke-mock-server"
    exit 0
fi
target=""
prev=""
for a in "$@"; do [[ "$prev" == "--target" ]] && target="$a"; prev="$a"; done
if [[ "$target" == "${FAKE_FAIL_TARGET:-}" ]]; then
    echo "error: fake build failure of $target" >&2
    exit 101
fi
python3 -I "$FAKE_ROOT/notices_test.py" cargo "$target" || exit 1
commit="${FAKE_BAKED_COMMIT:-${NAPARNIK_BUILD_COMMIT:-}}"
version="${FAKE_BAKED_VERSION:-${NAPARNIK_RELEASE_VERSION:-}}"
exe="naparnik"
[[ "$target" == *-windows-* ]] && exe="naparnik.exe"
mkdir -p "$CARGO_TARGET_DIR/$target/release"
cat > "$CARGO_TARGET_DIR/$target/release/$exe" << BIN
#!/bin/sh
case "\$1" in
    --version) echo "naparnik $version ($commit, $target)" ;;
    doctor) echo "no key: run naparnik login, get one at portal.1c.ru"; exit 1 ;;
    exec) cat "$FAKE_ROOT/answer" ;;
esac
BIN
chmod 755 "$CARGO_TARGET_DIR/$target/release/$exe"
EOF
cat > "$T/bin/rustup" << 'EOF'
#!/usr/bin/env bash
[[ "$*" == "target list --installed" ]] && printf '%s\n' x86_64-unknown-linux-musl \
    aarch64-unknown-linux-musl x86_64-pc-windows-gnu aarch64-apple-darwin x86_64-apple-darwin
exit 0
EOF
cat > "$T/bin/rustc" << 'EOF'
#!/bin/sh
if [ "$1" = -vV ]; then
    echo "commit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf"
else
    echo "rustc 1.99.0 (fake)"
fi
EOF
cat > "$T/bin/x86_64-w64-mingw32-gcc" << 'EOF'
#!/bin/sh
if [ "$1" = -dumpfullversion ]; then echo "${FAKE_GCC:-12-win32}"; exit 0; fi
echo '#define __MINGW64_VERSION_MAJOR 10'
echo '#define __MINGW64_VERSION_MINOR 0'
echo '#define __MINGW64_VERSION_BUGFIX 0'
EOF
printf '#!/bin/sh\nexit 0\n' > "$T/bin/clang"
printf '#!/bin/sh\nexec "$@"\n' > "$T/bin/wine"
chmod 755 "$T/bin/"*
export PATH="$T/bin:$PATH"
# The smoke check's expected answer, taken from the script under test.
sed -n 's/^answer="\(.*\)"$/\1/p' "$source_repo/scripts/release-smoke.sh" > "$T/answer"

# ---- the repo under test ----
R="$T/repo"
mkdir -p "$R/scripts"
cp "$source_repo/scripts/"*.sh "$source_repo/scripts/"*.py "$source_repo/scripts/install.ps1" "$R/scripts/"
cp -R "$source_repo/scripts/quickstart" "$R/scripts/"
cp -R "$source_repo/notices" "$R/"
cp "$source_repo/README.md" "$source_repo/LICENSE" "$source_repo/.gitattributes" "$R/"
cp "$source_repo/Cargo.toml" "$source_repo/Cargo.lock" "$source_repo/rust-toolchain.toml" "$R/"
cp "$source_repo/scripts/tests/release_notices_test.py" "$T/notices_test.py"
for f in "$source_repo"/crates/*/Cargo.toml "$source_repo"/crates/*/build.rs; do
    crate="$R/crates/$(basename "$(dirname "$f")")"
    mkdir -p "$crate"
    cp "$f" "$crate/"
done
git_r() { git -C "$R" -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null "$@"; }
git_r init -q -b main
git_r add -A
git_r commit -qm base
# main as the last fetch saw it: only its commits get a release version.
pushed() { git_r update-ref refs/remotes/origin/main HEAD; }
recommit() { echo "$1" >> "$R/changes.txt" && git_r add changes.txt && git_r commit -qm "$1"; }
commit_of() { git_r rev-parse --short HEAD; }
counted() { [[ "$(bash "$R/scripts/release-version.sh" 2> "$T/version.err")" == "$1" ]]; }

# ---- the version: one per commit, the same for the same commit, growing along main ----
series="$(awk '/^version = "/ {gsub(/"/,"",$3); sub(/\.0-dev$/,"",$3); print $3; exit}' "$R/Cargo.toml")"
expect "version: the series of Cargo.toml" test "$series" = 0.3
expect "version: a commit that is not in main: not a release version" counted "$series.1-dev.g$(commit_of)"
expect "version: ... and says so" grep -q "not a commit of origin/main" "$T/version.err"
pushed
first="$(git_r rev-parse HEAD)"
expect "version: the first commit of main" counted "$series.1"
expect "version: the same commit again" counted "$series.1"
recommit second
pushed
second="$(git_r rev-parse HEAD)"
expect "version: the next commit of main is larger" counted "$series.2"
# A branch from the first commit has as many commits as main; so has its commit after the merge.
git_r checkout -q -b side "$first"
recommit side
side="$(git_r rev-parse HEAD)"
expect "version: a branch commit with the count of a main commit" counted "$series.2-dev.g$(commit_of)"
git_r checkout -q main
git_r merge -q --no-ff -s ours -m "merge side" side
pushed
expect "version: a merge into main is larger" counted "$series.4"
git_r checkout -q "$side"
expect "version: a merged branch commit is still not a release" counted "$series.2-dev.g$(commit_of)"
git_r checkout -q "$second"
expect "version: an older commit of main as before" counted "$series.2"
git_r checkout -q main
git clone -q --depth 1 "file://$R" "$T/shallow" 2> /dev/null
bash "$T/shallow/scripts/release-version.sh" > "$T/shallow.out" 2> "$T/version.err"
expect "version: a shallow clone is refused" test $? -ne 0 -a ! -s "$T/shallow.out"
expect "version: a shallow clone: says why" grep -q "shallow clone" "$T/version.err"

# ---- build, pack, finish: each run in directories of its own ----
version="$series.4"
commit="$(commit_of)"
runs=0
build() {
    runs=$((runs + 1))
    out="$T/run$runs"
    dist="$out/$version"
    mkdir -p "$out/build"
    CARGO_TARGET_DIR="$out/target" NAPARNIK_RELEASE_VERSION="$version" NAPARNIK_BUILD_COMMIT="$commit" \
        bash "$R/scripts/release-build.sh" "$out/build" "$@" > "$out/build/results.txt" 2> "$out/build.log"
}
pack() { python3 -I "$R/scripts/release_pack.py" pack "$version" "$out/build" "$dist" "$@" > "$out/pack.log" 2>&1; }
finish() { python3 -I "$R/scripts/release_pack.py" finish "$version" "$commit" "$dist" > "$out/finish.log" 2>&1; }
result_has() { grep -q "^RESULT $1" "$out/build/results.txt"; }
sums_check() {
    if command -v sha256sum > /dev/null 2>&1; then
        (cd "$dist" && sha256sum -c SHA256SUMS > /dev/null)
    else
        (cd "$dist" && shasum -a 256 -c SHA256SUMS > /dev/null)
    fi
}
all5=(x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnu aarch64-apple-darwin x86_64-apple-darwin)
native="$(uname -m | sed 's/^arm64$/aarch64/')-unknown-linux-musl"
cross=aarch64-apple-darwin
if [[ "$(uname -s)" == Darwin ]]; then
    native="$(uname -m | sed 's/^arm64$/aarch64/')-apple-darwin"
    cross=x86_64-unknown-linux-musl
fi

build "${all5[@]}"
expect "all five targets: built" test $? -eq 0
expect "native target: smoke check passed" result_has "$native built .*smoke-ok(native)"
expect "a target this host cannot run: version line found in the binary" result_has "$cross built .*commit-in-binary"
expect "windows: wine --version compared" result_has "x86_64-pc-windows-gnu built .*smoke-version-ok(wine)"
expect "all five targets: packed" pack "${all5[@]}"
expect "all five targets: finished" finish
if [[ ! -s "$dist/SHA256SUMS" ]]; then
    cat "$out/build.log" "$out/build/results.txt" "$out/pack.log" "$out/finish.log" >&2
fi
expect "SHA256SUMS verifies" sums_check
expect "SHA256SUMS has the five archives" test "$(grep -c . "$dist/SHA256SUMS")" -eq 5
for t in "${all5[@]}"; do
    expect "$t: files, owner, complete notices, deterministic bytes" \
        python3 -I "$T/notices_test.py" check "$R" "$dist" "$t"
    expect "$t: in the notes and in RELEASE.txt" \
        test "$(grep -c -- "naparnik-$version-$t\." "$dist/NOTES.md")" -eq 2 -a "$(grep -c "^  $t: built .* -> naparnik-$version-$t\." "$dist/RELEASE.txt")" -eq 1
done
expect "NOTES.md links to the source of the version" grep -qF "/tree/v$version)" "$dist/NOTES.md"
smoke_alone() { # smoke_alone VERSION: the check of a finished program without the mock server
    NAPARNIK_RELEASE_VERSION="$1" NAPARNIK_BUILD_COMMIT="$commit" bash "$R/scripts/release-smoke.sh" \
        "$out/build/$native/naparnik" "$native" - "$out/smoke" > "$out/smoke.log" 2>&1
}
expect "a finished program: checked without the mock server" smoke_alone "$version"
expect "a finished program: doctor --offline too" grep -q "doctor --offline without a key (exit 1): ok" "$out/smoke.log"
smoke_alone "$series.99"
expect "a finished program of another version: refused" test $? -ne 0
expect "RELEASE.txt has the commit" grep -qx "commit: $commit" "$dist/RELEASE.txt"
expect "RELEASE.txt has the compiler" grep -qx "  $(uname -s): rustc 1.99.0 (fake)" "$dist/RELEASE.txt"
expect "notices: reject missing, misassigned, stale and damaged inputs" \
    python3 -I "$T/notices_test.py" negatives "$R" "$T/tmp"

python3 -I -m zipfile -e "$dist/naparnik-$version-x86_64-pc-windows-gnu.zip" "$T/tmp"
tar -xzf "$dist/naparnik-$version-$native.tar.gz" -C "$T/tmp"
unix="$T/tmp/naparnik-$version-$native"
windows="$T/tmp/naparnik-$version-x86_64-pc-windows-gnu"
expect "tar.gz: the program and the installer can run" test -x "$unix/naparnik" -a -x "$unix/install.sh"
expect "tar.gz: README.md, LICENSE, install.sh byte for byte" bash -c \
    "cmp '$unix/README.md' '$source_repo/README.md' && cmp '$unix/LICENSE' '$source_repo/LICENSE' && cmp '$unix/install.sh' '$source_repo/scripts/install.sh'"
expect "tar.gz: QUICKSTART.txt is the Unix one" cmp "$unix/QUICKSTART.txt" "$source_repo/scripts/quickstart/unix.txt"
expect "zip: LICENSE, install.ps1 byte for byte" bash -c \
    "cmp '$windows/LICENSE' '$source_repo/LICENSE' && cmp '$windows/install.ps1' '$source_repo/scripts/install.ps1'"
expect "zip: QUICKSTART.txt is the Windows one" cmp "$windows/QUICKSTART.txt" "$source_repo/scripts/quickstart/windows.txt"
# Notepad and PowerShell 5.1 need them.
bom_of() { head -c 3 "$1" | od -An -tx1 | tr -d ' \n'; }
expect "zip: QUICKSTART.txt starts with a UTF-8 BOM" test "$(bom_of "$windows/QUICKSTART.txt")" = efbbbf
expect "zip: install.ps1 starts with a UTF-8 BOM" test "$(bom_of "$windows/install.ps1")" = efbbbf
expect "zip: QUICKSTART.txt has CRLF line ends only" \
    test "$(grep -c $'\r$' "$windows/QUICKSTART.txt")" -gt 0 -a "$(grep -vc $'\r$' "$windows/QUICKSTART.txt")" -eq 0
expect "QUICKSTART.txt names the installer and naparnik login" bash -c \
    "grep -q 'install.sh' '$unix/QUICKSTART.txt' && grep -q 'naparnik login' '$unix/QUICKSTART.txt' \
        && grep -q 'install.ps1' '$windows/QUICKSTART.txt' && grep -q 'naparnik login' '$windows/QUICKSTART.txt'"
before="$(cat "$dist/SHA256SUMS")"
pack "${all5[@]}" && finish
expect "packed again: the same bytes" test -n "$before" -a "$before" = "$(cat "$dist/SHA256SUMS")"

# ---- a target that failed never gets into a release ----
FAKE_FAIL_TARGET=x86_64-pc-windows-gnu build "$native" x86_64-pc-windows-gnu
expect "failed build: exit non-zero" test $? -ne 0
expect "failed build: says so" result_has "x86_64-pc-windows-gnu failed build"
expect "failed build: not packed" bash -c "! python3 -I '$R/scripts/release_pack.py' pack '$version' '$out/build' '$dist' x86_64-pc-windows-gnu 2> /dev/null"
expect "failed build: the other target is packed" pack "$native"
expect "an incomplete set: finish refuses" bash -c "! python3 -I '$R/scripts/release_pack.py' finish '$version' '$commit' '$dist' 2> /dev/null"
expect "an incomplete set: no sums" test ! -e "$dist/SHA256SUMS"
# A binary left from an earlier run in the out dir must not be shipped either.
FAKE_FAIL_TARGET="$native" CARGO_TARGET_DIR="$out/target" bash "$R/scripts/release-build.sh" "$out/build" "$native" > /dev/null 2>&1
expect "failed build: the earlier binary is gone" test ! -e "$out/build/$native"

FAKE_CHANGED_FEATURES=x86_64-pc-windows-gnu build x86_64-pc-windows-gnu
expect "changed package features: not packed" bash -c "! python3 -I '$R/scripts/release_pack.py' pack '$version' '$out/build' '$dist' x86_64-pc-windows-gnu 2> '$out/err'"
expect "changed package features: says why" grep -q "unreviewed target, compiler, package or feature set" "$out/err"
FAKE_GCC=13-win32 build x86_64-pc-windows-gnu
expect "another GCC: not packed" bash -c "! python3 -I '$R/scripts/release_pack.py' pack '$version' '$out/build' '$dist' x86_64-pc-windows-gnu 2> /dev/null"

mv "$T/bin/x86_64-w64-mingw32-gcc" "$T/mingw.off"
# A real mingw of this machine would be found in its place.
if ! command -v x86_64-w64-mingw32-gcc > /dev/null 2>&1; then
    build x86_64-pc-windows-gnu
    expect "windows without mingw: skipped" result_has "x86_64-pc-windows-gnu skipped no-compiler"
    expect "windows without mingw: not packed" bash -c "! python3 -I '$R/scripts/release_pack.py' pack '$version' '$out/build' '$dist' x86_64-pc-windows-gnu 2> /dev/null"
fi
mv "$T/mingw.off" "$T/bin/x86_64-w64-mingw32-gcc"

# ---- the smoke check compares the version and the commit ----
FAKE_BAKED_COMMIT=deadbee build "$native" "$cross" x86_64-pc-windows-gnu
expect "another commit in the binaries: exit non-zero" test $? -ne 0
expect "another commit: native" result_has "$native failed smoke-failed(native)"
expect "another commit: cross" result_has "$cross failed smoke-failed(commit-not-in-binary)"
expect "another commit: wine" result_has "x86_64-pc-windows-gnu failed smoke-failed(wine)"
expect "another commit: no binary left" test ! -e "$out/build/$native"
FAKE_BAKED_VERSION="$series.0-dev" build "$native" "$cross" x86_64-pc-windows-gnu
expect "another version in the binaries: all failed" test "$(grep -c ' failed smoke-failed' "$out/build/results.txt")" -eq 3

echo "release_test: $passes passed, $fails failed"
if [[ -x /usr/bin/trash ]]; then /usr/bin/trash "$T"; fi
[[ "$fails" -eq 0 ]]
