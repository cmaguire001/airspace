#!/bin/sh
set -eu

cd "$(git rev-parse --show-toplevel)"
fixtures=tests/tooling/comments-gate

check_gate() {
  test_name=$1
  expected_status=$2
  expected_output=$3
  shift 3

  status=0
  output=$(sh tests/tooling/comments-gate.sh "$@" 2>&1) || status=$?
  if [ "$status" -ne "$expected_status" ] || [ "$output" != "$expected_output" ]; then
    printf '%s: expected exit %s, got %s\n' "$test_name" "$expected_status" "$status" >&2
    printf 'Expected output:\n%s\nActual output:\n%s\n' "$expected_output" "$output" >&2
    exit 1
  fi
}

findings=$(cat <<'EXPECTED'
tests/tooling/comments-gate/violating/sample.rs:1: TODO-style marker: // TODO: replace this
tests/tooling/comments-gate/violating/sample.rs:2: plan reference: // Phase 2 checks this value.
tests/tooling/comments-gate/violating/sample.rs:3: commented-out code: // let old_value = 7;
tests/tooling/comments-gate/violating/sample.sh:2: banner: # ==== Setup ====
tests/tooling/comments-gate/violating/sample.sh:3: history of the change, not a fact about the code: # Before the fix this printed twice.
comments-gate: 5 comment(s) break AGENTS.md's Comments section
EXPECTED
)

check_gate 'all findings in a directory' 1 "$findings" "$fixtures/violating"
check_gate 'findings from reversed and repeated paths' 1 "$findings" \
  "$fixtures/violating/sample.sh" "$fixtures/missing.rs" "$fixtures/violating/sample.rs" "$fixtures/violating/sample.sh"
check_gate 'a named fixture tree overrides its parent exclusion' 1 "$findings" \
  tests/tooling "$fixtures"
check_gate 'clean directory' 0 '' "$fixtures/clean"
check_gate 'fixture trees excluded from a parent scan' 0 '' tests/tooling
check_gate 'fixture trees excluded from an absolute parent scan' 0 '' "$PWD/tests/tooling"
check_gate 'clean file beside missing and unsupported paths' 0 '' \
  "$fixtures/clean/sample.rs" "$fixtures/missing.rs" README.md
check_gate 'no supported files' 0 '' "$fixtures/missing.rs" README.md
