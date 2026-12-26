#!/usr/bin/env bash
# Build release binaries on THIS host (called by .github/workflows/release.yml, packed by scripts/release_pack.py).
#   scripts/release-build.sh OUT_DIR TARGET...
# For each target: `rustup target add` (user toolchain), `cargo build -p naparnik-cli --release
# --locked --target T`, the binary goes to OUT_DIR/T/, then scripts/release-smoke.sh runs it when
# this host can (same OS and architecture, Rosetta for x86_64 on arm64 macOS, wine for Windows if
# installed). Environment: CARGO_TARGET_DIR (required), NAPARNIK_RELEASE_VERSION (the
# version the program shows) and NAPARNIK_BUILD_COMMIT (short commit for --version, maybe with
# -dirty; the smoke check expects both there), CARGO_BUILD_JOBS. OUT_DIR/T is
# removed before T is built, so a failed build leaves no binary of an earlier run there.
# A binary this host cannot run must contain its version line `<version> (<commit>, T)` (one string
# literal of the binary, from build.rs); under wine `--version` must print it. With NAPARNIK_REQUIRE_SMOKE=1
# a missing runner fails the build instead (both macOS programs must run on the build host).
# Prints `RUSTC <rustc -V>` once and one `RESULT <target> <built|skipped|failed> …` line per target:
#   RESULT T built size=N smoke-ok(R)|smoke-version-ok(wine)|smoke-not-run(…) commit-in-binary
#                                                        the binary is in OUT_DIR/T
#   RESULT T failed build|rustup-target-add|smoke-failed(R)|commit-not-in-binary
#   RESULT T skipped no-compiler                         no C compiler/linker for T on this host
# Exit code 1 if any target failed (a skipped one does not count here; scripts/release_pack.py refuses it).
set -uo pipefail

if [[ $# -lt 2 ]]; then
    echo "usage: release-build.sh OUT_DIR TARGET..." >&2
    exit 2
fi
out_dir="$1"
shift
: "${CARGO_TARGET_DIR:?CARGO_TARGET_DIR must be set}"
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo" || exit 1
mkdir -p "$out_dir" "$CARGO_TARGET_DIR"
out_dir="$(cd "$out_dir" && pwd)" # the smoke check runs the program from another directory

echo "RUSTC $(rustc -V 2>&1 | head -n 1)"
host_os="$(uname -s)"
host_arch="$(uname -m)"
[[ "$host_arch" == "arm64" ]] && host_arch="aarch64"

# C compiler for the musl targets on a Linux host without musl-gcc (the C code of ring): clang
# targets either architecture itself (`--target=<arch>-linux-musl`; ring needs only the compiler's
# own headers). aarch64 on an x86_64 host also needs a linker: rust-lld (shipped with rustup, found
# by rustc in its own sysroot) with the target's self-contained musl crt objects and libc.a.
# Checked 2026-12-18: rustc book "Codegen options" (-C linker, -C linker-flavor=ld.lld: lld in GNU ld
# mode, -C link-self-contained=yes: only objects/libraries shipped with Rust) and the cc
# crate's docs (CC_<target> / CFLAGS_<target> with underscores; without them cc looks for
# <arch>-linux-musl-gcc, which this host does not have).
setup_musl() {
    local target="$1"
    local arch="${target%%-*}"
    local var="${target//-/_}"
    if [[ "$host_os" != "Linux" ]] || command -v "$arch-linux-musl-gcc" > /dev/null 2>&1; then
        return 0
    fi
    if ! command -v clang > /dev/null 2>&1; then
        echo "$target: no clang and no $arch-linux-musl-gcc on this host for the C code (ring)" >&2
        return 1
    fi
    export "CC_$var=clang"
    # llvm-ar writes a symbol index for foreign objects too (GNU ar here knows only x86 ELF).
    local ar
    ar="$(command -v llvm-ar || ls /usr/lib/llvm-*/bin/llvm-ar 2> /dev/null | tail -n 1 || true)"
    [[ -n "$ar" ]] || ar="ar"
    export "AR_$var=$ar"
    export "CFLAGS_$var=--target=$arch-linux-musl"
    if [[ "$arch" != "$host_arch" ]]; then
        local upper
        upper="$(echo "$var" | tr "[:lower:]" "[:upper:]")"
        export "CARGO_TARGET_${upper}_LINKER=rust-lld"
        export "CARGO_TARGET_${upper}_RUSTFLAGS=-C linker-flavor=ld.lld -C link-self-contained=yes"
    fi
    return 0
}

# How this host can run a binary of the target: "native", "rosetta", "wine" or "" (it cannot).
runner_for() {
    local target="$1"
    case "$target" in
        *-pc-windows-*)
            command -v wine > /dev/null 2>&1 && echo "wine"
            return 0
            ;;
    esac
    local arch="${target%%-*}"
    local os=""
    case "$target" in
        *-linux-*) os="Linux" ;;
        *-apple-darwin) os="Darwin" ;;
    esac
    [[ "$os" == "$host_os" ]] || return 0
    if [[ "$arch" == "$host_arch" ]]; then
        echo "native"
    elif [[ "$os" == "Darwin" && "$arch" == "x86_64" ]] && arch -x86_64 /usr/bin/true 2> /dev/null; then
        echo "rosetta"
    fi
}

smoke_without_runner() {
    local binary="$1" expected="$2" reason="no-runner-on-$host_os-$host_arch"
    if [[ "${NAPARNIK_REQUIRE_SMOKE:-}" == 1 ]]; then
        echo "smoke-failed($reason)"
    elif LC_ALL=C grep -aqF "$expected" "$binary"; then
        echo "smoke-not-run($reason) commit-in-binary"
    else
        echo "smoke-failed(commit-not-in-binary)"
    fi
}

mock=""
build_mock() {
    [[ -n "$mock" ]] && return 0
    # The mock server of the smoke check: a native debug build of naparnik-testkit.
    if CARGO_PROFILE_DEV_DEBUG=0 cargo build -p naparnik-testkit --bin smoke-mock-server --locked; then
        mock="$CARGO_TARGET_DIR/debug/smoke-mock-server"
    else
        return 1
    fi
}

# The linker of the Windows (GNU) target: rustc calls x86_64-w64-mingw32-gcc (mingw-w64).
have_windows_linker() {
    local arch="${1%%-*}"
    command -v "$arch-w64-mingw32-gcc" > /dev/null 2>&1
}

status=0
for target in "$@"; do
    exe="naparnik"
    [[ "$target" == *-windows-* ]] && exe="naparnik.exe"
    # No binary of an earlier run may stay for this target (a failed build must ship nothing).
    rm -rf -- "${out_dir:?}/$target"
    if [[ "$target" == *-linux-musl ]] && ! setup_musl "$target"; then
        echo "RESULT $target skipped no-compiler"
        continue
    fi
    if [[ "$target" == *-windows-gnu ]] && ! have_windows_linker "$target"; then
        echo "$target: no ${target%%-*}-w64-mingw32-gcc (mingw-w64) on this host" >&2
        echo "RESULT $target skipped no-compiler"
        continue
    fi
    if ! rustup target list --installed | grep -qx "$target"; then
        rustup target add "$target" || {
            echo "RESULT $target failed rustup-target-add"
            status=1
            continue
        }
    fi
    echo "=== build $target" >&2
    messages="$CARGO_TARGET_DIR/$target-cargo.jsonl"
    if ! cargo build -p naparnik-cli --release --locked --target "$target" \
        --message-format=json-render-diagnostics > "$messages"; then
        echo "RESULT $target failed build"
        status=1
        continue
    fi
    mkdir -p "$out_dir/$target"
    # Only the normalized target graph goes with the binary; the raw paths of this host stay here.
    if ! python3 -I scripts/notices.py capture "$target" "$messages" > "$out_dir/$target/notice-graph.json"; then
        echo "RESULT $target failed notice-graph"
        status=1
        continue
    fi
    cp "$CARGO_TARGET_DIR/$target/release/$exe" "$out_dir/$target/$exe"
    size="$(wc -c < "$out_dir/$target/$exe" | tr -d ' ')"

    runner="$(runner_for "$target")"
    commit="${NAPARNIK_BUILD_COMMIT:-}"
    if [[ -n "$commit" ]]; then expected_tail="($commit, $target)"; else expected_tail="($target)"; fi
    version="${NAPARNIK_RELEASE_VERSION:-}"
    if [[ -z "$runner" ]]; then
        smoke="$(smoke_without_runner "$out_dir/$target/$exe" "${version:+$version }$expected_tail")"
    elif [[ "$runner" == "wine" ]]; then
        wine_out="$(wine "$out_dir/$target/$exe" --version 2> /dev/null | tr -d '\r')"
        echo "wine: $wine_out" >&2
        if [[ "$wine_out" == "naparnik "${version:-*}" $expected_tail" && "$wine_out" != *$'\n'* ]]; then
            smoke="smoke-version-ok(wine)"
        else
            smoke="smoke-failed(wine)"
        fi
    else
        if build_mock && bash scripts/release-smoke.sh "$out_dir/$target/$exe" "$target" "$mock" \
            "$CARGO_TARGET_DIR/smoke-$target"; then
            smoke="smoke-ok($runner)"
        else
            smoke="smoke-failed($runner)"
        fi
    fi
    if [[ "$smoke" == smoke-failed* ]]; then
        # A binary that failed its smoke check is not shipped.
        rm -rf -- "${out_dir:?}/$target"
        echo "RESULT $target failed $smoke"
        status=1
        continue
    fi
    echo "RESULT $target built size=$size $smoke"
done
exit "$status"
