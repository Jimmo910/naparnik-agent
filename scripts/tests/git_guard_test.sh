#!/usr/bin/env bash
# Script-level tests of scripts/git-guard.sh (and scripts/git_guard.py, .githooks/pre-commit) on throwaway
# git repositories. Linux and macOS; run by scripts/check.sh:
#   bash scripts/tests/git_guard_test.sh
#   GIT_GUARD_TEST_SOURCE=DIR bash scripts/tests/git_guard_test.sh   test the guard of another checkout
# Everything lives in one temp dir: a HOME without git config, and one repository per case with a copy of
# the guard and the hook. Commits go through the hook with `git -c core.hooksPath=.githooks`
# (no config is written). Secrets and identifiers are made at run time from pieces and random bytes, so
# this file contains nothing a scanner or the guard itself would flag; no planted value may appear in the
# guard's output. The fake key case needs gitleaks (NAPARNIK_GITLEAKS or PATH or Homebrew's); without it
# it is reported as skipped (GIT_GUARD_TEST_REQUIRE_GITLEAKS=1 makes that a failure) and the other hook
# cases run with a stub gitleaks that finds nothing; "hook mode without gitleaks is an error" runs everywhere.
# At the end the temp dir goes to the Trash on macOS; over ssh and on a CI runner exactly that directory is removed
# instead.
set -uo pipefail

source_repo="${GIT_GUARD_TEST_SOURCE:-$(cd "$(dirname "$0")/../.." && pwd)}"
T="$(mktemp -d "${TMPDIR:-/tmp}/git-guard-test.XXXXXX")"
T="$(cd "$T" && pwd -P)"
mkdir -p "$T/home"
export HOME="$T/home" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=guard-test GIT_AUTHOR_EMAIL=guard-test@example.invalid
export GIT_COMMITTER_NAME=guard-test GIT_COMMITTER_EMAIL=guard-test@example.invalid
unset NAPARNIK_REQUIRE_GITLEAKS
fails=0
passes=0
skips=0
ok() { echo "ok   $1"; passes=$((passes + 1)); }
bad() { echo "FAIL $1" >&2; fails=$((fails + 1)); }
skip() { echo "skip $1"; skips=$((skips + 1)); }

# The gitleaks the guard would find (same order as scripts/git-guard.sh).
gitleaks="${NAPARNIK_GITLEAKS:-$(command -v gitleaks 2> /dev/null)}"
for g in /opt/homebrew/bin/gitleaks /usr/local/bin/gitleaks; do
    [[ -z "$gitleaks" && -x "$g" ]] && gitleaks="$g"
done
[[ -n "$gitleaks" && -x "$gitleaks" ]] || gitleaks=""
# The hook cases of the other checks run everywhere: without gitleaks a stub that finds nothing stands in.
mkdir -p "$T/bin"
printf '#!/usr/bin/env bash\necho "[]"\n' > "$T/bin/gitleaks-stub"
chmod 755 "$T/bin/gitleaks-stub"
hook_gitleaks="${gitleaks:-$T/bin/gitleaks-stub}"
stub=""
[[ -n "$gitleaks" ]] || stub=" (gitleaks stub)"

hex() { LC_ALL=C tr -dc '0-9a-f' < /dev/urandom | head -c "$1"; }
synthetic_uuid() { echo "00000000-0000-4$(hex 3)-8$(hex 3)-$(hex 12)"; }
# A UUID of the kind a real recording has: not starting with 00000000-0000.
real_uuid() { echo "$(hex 7)f-$(hex 4)-4$(hex 3)-a$(hex 3)-$(hex 12)"; }
# An AWS-style access key id gitleaks detects (aws-access-token), assembled at run time.
fake_aws_key() { printf '%s%s' "AK" "IA$(LC_ALL=C tr -dc 'A-Z2-7' < /dev/urandom | head -c 16)"; }
fixture_dir=crates/naparnik-api/tests/fixtures

# new_repo NAME: a repository with the guard and one synthetic fixture, the manifest written by
# --update-manifest, committed through the hook. Prints its path.
new_repo() {
    local r="$T/$1"
    mkdir -p "$r/scripts" "$r/.githooks" "$r/$fixture_dir/demo" "$r/crates/demo/src"
    cp "$source_repo/scripts/git-guard.sh" "$source_repo/scripts/git_guard.py" "$r/scripts/"
    cp "$source_repo/.githooks/pre-commit" "$r/.githooks/"
    cp "$source_repo/.gitignore" "$r/"
    [[ -f "$source_repo/.gitleaks.toml" ]] && cp "$source_repo/.gitleaks.toml" "$r/"
    printf 'data: {"conversation_id":"%s","tool_call_id":"chatcmpl-tool-0000%s","url":"https://docs.example.com/a"}\n' \
        "$(synthetic_uuid)" "$(hex 12)" > "$r/$fixture_dir/demo/sse_01.txt"
    printf 'pub fn demo() -> u8 {\n    1\n}\n' > "$r/crates/demo/src/lib.rs"
    git -C "$r" init -q
    bash "$r/scripts/git-guard.sh" --update-manifest > "$T/$1.manifest.out" 2>&1 || echo "manifest failed" >> "$T/$1.manifest.out"
    git -C "$r" add -A
    echo "$r"
}

# commit DIR: commit the index through the project hook; the hook's output goes to DIR.out.
commit() { git -C "$1" -c core.hooksPath=.githooks -c commit.gpgsign=false commit -q -m test > "$1.out" 2>&1; }
guard() { bash "$1/scripts/git-guard.sh" --root "$1" "${@:2}" > "$1.out" 2>&1; }

# expect_code NAME WANT GOT [OUTFILE TEXT]: the exit code matches; the output has TEXT when given.
expect_code() {
    local name="$1" want="$2" got="$3" file="${4:-}" text="${5:-}"
    if [[ "$want" == nonzero && "$got" != 0 ]] || [[ "$want" == "$got" ]]; then
        if [[ -n "$text" ]] && ! grep -qF -- "$text" "$file"; then
            bad "$name: no \"$text\" in the output"
            sed 's/^/    /' "$file" >&2
        else
            ok "$name (exit $got)"
        fi
    else
        bad "$name: exit $got, expected $want"
        [[ -n "$file" ]] && sed 's/^/    /' "$file" >&2
    fi
}

# not_in_output NAME FILE VALUE: a planted value is never printed.
not_in_output() {
    if grep -qF -- "$3" "$2"; then bad "$1: the value appears in the output"; else ok "$1"; fi
}

# ---- G0: a clean synthetic tree passes, in check mode and through the hook ----
r="$(new_repo g0)"
expect_code "G0 --update-manifest on synthetic fixtures" 0 "$(grep -c 'manifest failed' "$T/g0.manifest.out")" "$T/g0.manifest.out"
NAPARNIK_GITLEAKS="${gitleaks:-/nonexistent}" guard "$r" --check
expect_code "G0 clean tree, check mode" 0 $? "$r.out" "git-guard: OK"
NAPARNIK_GITLEAKS="$hook_gitleaks" commit "$r"
expect_code "G0 clean tree, commit through the hook$stub" 0 $? "$r.out"

# ---- G1: a planted real-looking recording is refused ----
r="$(new_repo g1)"
uuid="$(real_uuid)"
call="chatcmpl-tool-$(hex 16)"
mkdir -p "$r/$fixture_dir/live"
printf 'data: {"conversation_id":"%s","tool_call_id":"%s","url":"https://its.%s/db/v8std"}\n' "$uuid" "$call" "1c.ru" \
    > "$r/$fixture_dir/live/sse_01.txt"
git -C "$r" add -A
guard "$r" --check
code=$?
expect_code "G1 recording, check mode" 1 "$code" "$r.out" "[fixtures] $fixture_dir/live/sse_01.txt: fixture file not in the synthetic manifest"
expect_code "G1 recording: UUID outside the synthetic pattern" 1 "$code" "$r.out" "[recording] $fixture_dir/live/sse_01.txt:1:"
expect_code "G1 recording: real call id" 1 "$code" "$r.out" "[call-id] $fixture_dir/live/sse_01.txt:1:"
expect_code "G1 recording: documentation host" 1 "$code" "$r.out" "host of the real service"
not_in_output "G1 the UUID is not printed" "$r.out" "$uuid"
not_in_output "G1 the call id is not printed" "$r.out" "$call"
cp "$r/$fixture_dir/SYNTHETIC.sha256" "$T/g1.manifest.before"
guard "$r" --update-manifest
expect_code "G1 --update-manifest refuses the recording" 1 $? "$r.out" "manifest NOT updated"
if cmp -s "$T/g1.manifest.before" "$r/$fixture_dir/SYNTHETIC.sha256"; then ok "G1 the manifest is unchanged"; else bad "G1 the manifest is unchanged"; fi
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --hook
expect_code "G1 hook mode without gitleaks is an error" 2 $? "$r.out" "gitleaks not found"
NAPARNIK_GITLEAKS=/nonexistent commit "$r"
expect_code "G1 commit through the hook without gitleaks is refused" nonzero $? "$r.out" "gitleaks not found"
if git -C "$r" rev-parse -q --verify HEAD > /dev/null; then bad "G1 nothing was committed"; else ok "G1 nothing was committed"; fi
NAPARNIK_GITLEAKS="$hook_gitleaks" commit "$r"
expect_code "G1 recording, commit through the hook$stub" 1 $? "$r.out" "[recording]"

# ---- G1b: a synthetic-looking fixture not in the manifest, and a changed listed fixture ----
r="$(new_repo g1b)"
printf 'data: {"id":"%s"}\n' "$(synthetic_uuid)" > "$r/$fixture_dir/demo/sse_02.txt"
printf 'data: {"changed":true}\n' >> "$r/$fixture_dir/demo/sse_01.txt"
guard "$r" --check
code=$?
expect_code "G1b unlisted fixture" 1 "$code" "$r.out" "[fixtures] $fixture_dir/demo/sse_02.txt: fixture file not in the synthetic manifest"
expect_code "G1b changed fixture" 1 "$code" "$r.out" "[fixtures] $fixture_dir/demo/sse_01.txt: fixture file differs from its hash"
guard "$r" --update-manifest
expect_code "G1b --update-manifest accepts deliberate synthetic changes" 0 $? "$r.out"
guard "$r" --check
expect_code "G1b passes after --update-manifest" 0 $? "$r.out" "git-guard: OK"
mkdir -p "$r/crates/demo/fixtures/x"
printf 'x\n' > "$r/crates/demo/fixtures/x/a.txt"
guard "$r" --check
expect_code "G1b any fixtures directory is guarded" 1 $? "$r.out" "[fixtures] crates/demo/fixtures/x/a.txt"
sed -i.bak '/synthetic/d' "$r/$fixture_dir/SYNTHETIC.sha256"
guard "$r" --check
expect_code "G1b manifest without the synthetic mark" 1 $? "$r.out" 'does not state that the files are "synthetic"'

# ---- G2: a planted fake key is refused by gitleaks ----
r="$(new_repo g2)"
key="$(fake_aws_key)"
printf 'pub const ACCESS_KEY_ID: &str = "%s";\n' "$key" >> "$r/crates/demo/src/lib.rs"
git -C "$r" add -A
if [[ -n "$gitleaks" ]]; then
    NAPARNIK_GITLEAKS="$gitleaks" guard "$r" --check
    expect_code "G2 fake key, check mode" 1 $? "$r.out" "[gitleaks] crates/demo/src/lib.rs:4: possible secret"
    not_in_output "G2 check mode does not print the key" "$r.out" "$key"
    NAPARNIK_GITLEAKS="$gitleaks" commit "$r"
    expect_code "G2 fake key, commit through the hook" 1 $? "$r.out" "[gitleaks] crates/demo/src/lib.rs:4: possible secret"
    not_in_output "G2 the hook does not print the key" "$r.out" "$key"
elif [[ "${GIT_GUARD_TEST_REQUIRE_GITLEAKS:-0}" == 1 ]]; then
    bad "G2 fake key: gitleaks not found"
else
    skip "G2 fake key (no gitleaks)"
fi
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --check
expect_code "G2 check mode without gitleaks warns and passes" 0 $? "$r.out" "WARNING: gitleaks not found"
NAPARNIK_GITLEAKS=/nonexistent NAPARNIK_REQUIRE_GITLEAKS=1 guard "$r" --check
expect_code "G2 check mode without gitleaks, NAPARNIK_REQUIRE_GITLEAKS=1" 2 $? "$r.out" "gitleaks not found"

# ---- G3: a UUID outside the fixtures is nobody's recording ----
r="$(new_repo g3)"
printf '// id %s\n' "$(real_uuid)" >> "$r/crates/demo/src/lib.rs"
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --check
expect_code "G3 a UUID outside fixtures passes" 0 $? "$r.out"

# ---- G4: force-added ignored file; real call id outside fixtures ----
r="$(new_repo g4)"
printf 'log\n' > "$r/build.log"
git -C "$r" add -f build.log
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --check
expect_code "G4 tracked file that .gitignore ignores" 1 $? "$r.out" "[ignored] build.log"
r="$(new_repo g4b)"
printf '// id chatcmpl-tool-%s\n' "$(hex 16)" >> "$r/crates/demo/src/lib.rs"
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --check
expect_code "G4 real-shaped call id outside fixtures" 1 $? "$r.out" "[call-id] crates/demo/src/lib.rs:4:"

# ---- G5: outside a git checkout ----
r="$T/g5"
mkdir -p "$r/scripts" "$r/$fixture_dir/demo"
cp "$source_repo/scripts/git-guard.sh" "$source_repo/scripts/git_guard.py" "$r/scripts/"
printf 'data: {"id":"%s"}\n' "$(real_uuid)" > "$r/$fixture_dir/demo/sse_01.txt"
mkdir -p "$r/target/debug"
printf 'data: {"id":"%s"}\n' "$(real_uuid)" > "$r/target/debug/ignored.txt"
NAPARNIK_GITLEAKS=/nonexistent guard "$r" --check
code=$?
expect_code "G5 no git: fixtures checked" 1 "$code" "$r.out" "[recording] $fixture_dir/demo/sse_01.txt:1:"
if grep -q "target/debug" "$r.out"; then bad "G5 no git: target/ skipped"; else ok "G5 no git: target/ skipped"; fi

echo "git_guard_test: $passes passed, $fails failed, $skips skipped"
# On a build host (over ssh) or a CI runner only this run's own temp dir is removed, by its exact path.
if [[ -z "${SSH_CONNECTION:-}" && -z "${GITHUB_ACTIONS:-}" ]] && [[ -x /usr/bin/trash ]]; then
    /usr/bin/trash "$T"
elif [[ "$T" == */git-guard-test.?????? && -d "$T/home" ]]; then
    rm -rf -- "$T"
fi
[[ "$fails" -eq 0 ]]
