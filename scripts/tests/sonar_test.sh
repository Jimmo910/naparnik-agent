#!/usr/bin/env bash
# Tests of scripts/sonar.sh without a scanner or network: the settings it requires, the scanner's arguments, its exit
# code. `echo` stands in for the scanner (it prints the arguments), `false` for one with a red quality gate. Linux and
# macOS; run by scripts/check.sh (step "== sonar.sh self-test"):
#   bash scripts/tests/sonar_test.sh
set -uo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
fails=0
passes=0
expect() { # expect NAME COMMAND...: the command succeeds
    local name="$1"
    shift
    if "$@"; then
        echo "ok   $name"
        passes=$((passes + 1))
    else
        echo "FAIL $name" >&2
        fails=$((fails + 1))
    fi
}
# run VAR=value...: sonar.sh with only these settings; output in $out, exit code in $code.
run() {
    out="$(env -u SONAR_TOKEN -u SONAR_ORGANIZATION -u SONAR_PROJECT_KEY SONAR_SCANNER=echo "$@" \
        bash "$repo/scripts/sonar.sh" 2>&1)"
    code=$?
}
settings=(SONAR_TOKEN=fake-token SONAR_ORGANIZATION=an-org SONAR_PROJECT_KEY=a_project)

for name in SONAR_TOKEN SONAR_ORGANIZATION SONAR_PROJECT_KEY; do
    run "${settings[@]}" "$name="
    expect "without $name: exit 2, nothing runs" test "$code" -eq 2 -a "$out" = "error: $name is not set"
done

run "${settings[@]}"
expect "a green scan: exit 0" test "$code" -eq 0
version="$(grep -m1 '^version = ' "$repo/Cargo.toml" | cut -d'"' -f2)"
for arg in sonar.organization=an-org sonar.projectKey=a_project "sonar.projectVersion=$version" \
    sonar.host.url=https://sonarcloud.io sonar.qualitygate.wait=true; do
    expect "argument $arg" grep -qF -- "-D$arg " <<< "$out"
done
expect "the token is not on the command line" test "${out/fake-token/}" = "$out"

run "${settings[@]}" SONAR_SCANNER=false
expect "a red quality gate: the scanner's exit code" test "$code" -eq 1

echo "sonar_test: $passes passed, $fails failed"
[[ "$fails" -eq 0 ]]
