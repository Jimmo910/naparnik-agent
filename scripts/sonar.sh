#!/usr/bin/env bash
# SonarQube Cloud analysis of this checkout: scans, waits for the quality gate and exits with the scanner's status (not 0
# when the gate is red). Run by the CI job "sonar"; not part of scripts/check.sh. See docs/QUALITY-GATES.md.
#   bash scripts/sonar.sh
# Environment (all required but the last):
#   SONAR_TOKEN         the analysis token; the scanner reads it from the environment, it is never on a command line
#   SONAR_ORGANIZATION  the organization key in SonarQube Cloud
#   SONAR_PROJECT_KEY   the project key there
#   SONAR_SCANNER       the scanner (default: sonar-scanner on PATH)
# On GitHub Actions the scanner itself finds out which pull request or branch it analyses. Missing settings exit 2.
set -euo pipefail

cd "$(dirname "$0")/.."

for name in SONAR_TOKEN SONAR_ORGANIZATION SONAR_PROJECT_KEY; do
    if [[ -z "${!name:-}" ]]; then
        echo "error: $name is not set" >&2
        exit 2
    fi
done
export SONAR_TOKEN
# Java takes the file name encoding from the locale; the Cyrillic names of the 1C fixtures crash the scanner without UTF-8.
export LC_ALL=C.UTF-8 LANG=C.UTF-8

# [workspace.package] of the root Cargo.toml: with the "previous version" new code period a new version moves the baseline.
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)

exec "${SONAR_SCANNER:-sonar-scanner}" \
    -Dsonar.host.url=https://sonarcloud.io \
    -Dsonar.organization="$SONAR_ORGANIZATION" \
    -Dsonar.projectKey="$SONAR_PROJECT_KEY" \
    -Dsonar.projectVersion="$version" \
    -Dsonar.qualitygate.wait=true \
    -Dsonar.qualitygate.timeout=900
