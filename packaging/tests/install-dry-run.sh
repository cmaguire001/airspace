#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
pkg=$(dirname "$here")
root=$(dirname "$pkg")
work=$(mktemp -d)
failures=0

fail() {
  echo "FAIL: $*" >&2
  failures=$((failures + 1))
}

# Stubs record any call, so a dry run that reaches the real tools shows up in $work/calls.
mkdir -p "$work/stubs" "$work/home" "$work/prefix" "$work/units"
for tool in cargo systemctl; do
  {
    echo '#!/bin/sh'
    echo "echo \"$tool \$*\" >> \"\$STUB_CALLS\""
  } >"$work/stubs/$tool"
  chmod +x "$work/stubs/$tool"
done

# Runs a script from packaging/ with every path confined to $work; sets $status and $out.
run_script() {
  local script=$1
  shift
  status=0
  env -u CARGO_TARGET_DIR \
    HOME="$work/home" PREFIX="$work/prefix" SYSTEMD_USER_DIR="$work/units" \
    STUB_CALLS="$work/calls" PATH="$work/stubs:$PATH" \
    bash "$pkg/$script" "$@" >"$work/out" 2>"$work/err" || status=$?
  out=$(<"$work/out")
}

expect_eq() {
  local name=$1 expected=$2 actual=$3
  if [ "$expected" != "$actual" ]; then
    fail "$name"
    diff <(printf '%s\n' "$expected") <(printf '%s\n' "$actual") >&2 || true
  fi
}

expect_untouched() {
  local name=$1
  expect_eq "$name: no file created under home, prefix or unit dir" "" \
    "$(find "$work/home" "$work/prefix" "$work/units" -mindepth 1)"
  if [ -e "$work/calls" ]; then
    fail "$name: a real tool was called: $(<"$work/calls")"
  fi
}

install_plan="+ cargo build --release --locked --manifest-path $root/Cargo.toml -p aspc -p airspaced
+ install -D -m 0755 $root/target/release/aspc $work/prefix/bin/aspc
+ install -D -m 0755 $root/target/release/airspaced $work/prefix/bin/airspaced
+ install -D -m 0644 $root/packaging/airspace.service $work/units/airspace.service
+ systemctl --user daemon-reload"
enable_step="+ systemctl --user enable --now airspace.service"

run_script install.sh --dry-run
expect_eq "install --dry-run exits 0" 0 "$status"
expect_eq "install --dry-run prints the plan and no enable step" "$install_plan" "$out"
expect_untouched "install --dry-run"

run_script install.sh --dry-run --enable
expect_eq "install --dry-run --enable exits 0" 0 "$status"
expect_eq "install --dry-run --enable ends with the enable step" "$install_plan
$enable_step" "$out"
expect_untouched "install --dry-run --enable"

run_script install.sh --enable --dry-run
expect_eq "install --enable --dry-run matches the other flag order" "$install_plan
$enable_step" "$out"
expect_untouched "install --enable --dry-run"

run_script install.sh --bogus --dry-run
expect_eq "install rejects an unknown flag with 64" 64 "$status"
expect_eq "install prints no plan for an unknown flag" "" "$out"
expect_untouched "install --bogus"

uninstall_plan="+ systemctl --user stop airspace.service
+ systemctl --user disable airspace.service
+ rm -f -- $work/prefix/bin/aspc $work/prefix/bin/airspaced $work/units/airspace.service
+ systemctl --user daemon-reload"

mkdir -p "$work/prefix/bin"
touch "$work/prefix/bin/aspc" "$work/prefix/bin/airspaced" "$work/units/airspace.service"
run_script uninstall.sh --dry-run
expect_eq "uninstall --dry-run exits 0" 0 "$status"
expect_eq "uninstall --dry-run prints the plan" "$uninstall_plan" "$out"
for installed in prefix/bin/aspc prefix/bin/airspaced units/airspace.service; do
  [ -e "$work/$installed" ] || fail "uninstall --dry-run removed $installed"
done
if [ -e "$work/calls" ]; then
  fail "uninstall --dry-run called a real tool: $(<"$work/calls")"
fi

run_script uninstall.sh --bogus
expect_eq "uninstall rejects an unknown flag with 64" 64 "$status"
expect_eq "uninstall prints no plan for an unknown flag" "" "$out"
[ -e "$work/prefix/bin/aspc" ] || fail "uninstall --bogus removed a file"

unit=$pkg/airspace.service
for line in Type=simple 'ExecStart=%h/.local/bin/airspaced' Delegate=yes KillMode=process \
  Restart=on-failure RuntimeDirectory=airspace RuntimeDirectoryPreserve=yes \
  WantedBy=default.target; do
  grep -qxF -- "$line" "$unit" || fail "airspace.service lacks the line $line"
done
if grep -qi 'ManagedOOM' "$unit"; then
  fail "airspace.service sets a ManagedOOM option"
fi

recursive_rm='(^|[^[:alnum:]_])rm[[:space:]]+(-[[:alpha:]]*[rR]|--recursive)|rmdir'
if grep -nE "$recursive_rm" "$pkg/install.sh" "$pkg/uninstall.sh"; then
  fail "a script removes directories"
fi

if command -v systemd-analyze >/dev/null 2>&1; then
  mkdir -p "$work/verify/.local/bin"
  printf '#!/bin/sh\nexit 0\n' >"$work/verify/.local/bin/airspaced"
  chmod +x "$work/verify/.local/bin/airspaced"
  sed "s|%h|$work/verify|" "$unit" >"$work/verify/airspace.service"
  if ! verify_out=$(systemd-analyze --user verify "$work/verify/airspace.service" 2>&1); then
    fail "systemd-analyze rejected the unit: $verify_out"
  fi
  if [ -n "$verify_out" ]; then
    fail "systemd-analyze warned about the unit: $verify_out"
  fi
fi

if [ "$failures" -ne 0 ]; then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "install-dry-run: ok"
