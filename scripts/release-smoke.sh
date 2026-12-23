#!/usr/bin/env bash
# Smoke check of one release binary on the host it runs on (called by scripts/release-build.sh and by the job "run" of
# .github/workflows/release.yml; Linux, macOS and Git Bash of Windows).
#   scripts/release-smoke.sh BINARY TARGET MOCK_SERVER WORK_DIR
# MOCK_SERVER "-": without check 3 (a host that has the finished program only).
# 1. `BINARY --version` prints `naparnik <version> (<commit>, TARGET)` with the commit of this
#    release (NAPARNIK_BUILD_COMMIT, e.g. 1a2b3c4 or 1a2b3c4-dirty) and its version
#    (NAPARNIK_RELEASE_VERSION; unset: any), or `naparnik <version> (TARGET)`
#    when NAPARNIK_BUILD_COMMIT is empty or unset.
# 2. `BINARY doctor` and `BINARY doctor --offline` in a clean HOME / config dir without a key: exit
#    code 1, point to `naparnik login` and portal.1c.ru (where to get a key), no panic.
# 3. `BINARY exec` against MOCK_SERVER (the testkit's smoke-mock-server): the scripted answer comes
#    back, exit code 0, and the mock saw exactly the scripted requests.
# Temporary files stay under WORK_DIR (inside the release target dir, removed with it).
set -euo pipefail

if [[ $# -ne 4 ]]; then
    echo "usage: release-smoke.sh BINARY TARGET MOCK_SERVER WORK_DIR" >&2
    exit 2
fi
bin="$1"
target="$2"
mock="$3"
commit="${NAPARNIK_BUILD_COMMIT:-}"
version="${NAPARNIK_RELEASE_VERSION:-}"
mkdir -p "$4"
work="$(mktemp -d "$4/run.XXXXXX")"
answer="Проверка сборки: ответ получен."
fail=0

check() {
    if [[ "$1" == ok ]]; then
        echo "smoke $target: $2: ok"
    else
        echo "smoke $target: $2: FAILED" >&2
        fail=1
    fi
}

# A clean environment: no NAPARNIK_* variables of the caller, an empty home and config dir.
mkdir -p "$work/home" "$work/project/.git"
clean_env=(env -i "PATH=/usr/bin:/bin" "HOME=$work/home" "TERM=dumb" "LANG=C.UTF-8"
    "NAPARNIK_CONFIG_DIR=$work/config" "NAPARNIK_DATA_DIR=$work/data"
    "XDG_CONFIG_HOME=$work/home/.config")
# Windows programs need it (sockets, random numbers).
if [[ -n "${SYSTEMROOT:-}" ]]; then
    clean_env+=("SYSTEMROOT=$SYSTEMROOT" "USERPROFILE=$work/home")
fi

# 1. --version
version_out="$("$bin" --version 2>&1)" || true
echo "$version_out"
if [[ -n "$commit" ]]; then expected_tail=" ($commit, $target)"; else expected_tail=" ($target)"; fi
if [[ "$version_out" == "naparnik "${version:-*}"$expected_tail" && "$version_out" != *$'\n'* ]]; then
    check ok "--version"
else
    check failed "--version (expected 'naparnik ${version:-<version>}$expected_tail')"
fi

# 2. doctor without a key
doctor() { # doctor ARGUMENT...
    local code=0
    (cd "$work/project" && "${clean_env[@]}" NAPARNIK_BASE_URL=http://127.0.0.1:9 "$bin" "$@") \
        > "$work/doctor.out" 2> "$work/doctor.err" || code=$?
    if [[ "$code" == 1 ]] && grep -q "naparnik login" "$work/doctor.out" \
        && grep -q "portal.1c.ru" "$work/doctor.out" \
        && ! grep -qi "panicked" "$work/doctor.out" "$work/doctor.err"; then
        check ok "$* without a key (exit 1)"
    else
        cat "$work/doctor.out" "$work/doctor.err" >&2
        check failed "$* without a key (exit $code)"
    fi
}
doctor doctor
doctor doctor --offline

if [[ "$mock" == "-" ]]; then
    exit "$fail"
fi

# 3. exec against the mock server
"$mock" "$work/mock.stop" > "$work/mock.url" 2> "$work/mock.err" &
mock_pid=$!
url=""
for _ in $(seq 1 100); do
    url="$(head -n 1 "$work/mock.url" 2> /dev/null || true)"
    [[ -n "$url" ]] && break
    sleep 0.1
done
set +e
(cd "$work/project" && "${clean_env[@]}" NAPARNIK_BASE_URL="$url" NAPARNIK_API_KEY=smoke-key \
    "$bin" exec "Проверка") > "$work/exec.out" 2> "$work/exec.err" < /dev/null
code=$?
touch "$work/mock.stop"
wait "$mock_pid"
mock_code=$?
set -e
if [[ -n "$url" && "$code" == 0 && "$mock_code" == 0 ]] && grep -qF "$answer" "$work/exec.out"; then
    check ok "exec against the mock server"
else
    cat "$work/exec.out" "$work/exec.err" "$work/mock.err" >&2
    check failed "exec against the mock server (exit $code, mock $mock_code)"
fi

exit "$fail"
