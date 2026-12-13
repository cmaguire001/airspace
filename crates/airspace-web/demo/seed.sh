#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf 'dashboard demo: %s\n' "$*" >&2
    exit 1
}

is_session() {
    [[ -O $1 && -S $1/aspc.sock && -f $1/aspc.path && -f $1/machine.toml ]] &&
        python3 -I - "$1/aspc.sock" <<'PY'
import socket
import sys

with socket.socket(socket.AF_UNIX) as connection:
    connection.settimeout(0.5)
    try:
        connection.connect(sys.argv[1])
    except OSError:
        sys.exit(1)
PY
}

active_requests() {
    local status
    status=$(timeout 2s "$aspc" --json status) &&
        jq -r '[.gates[].id, .queued[].id, .running[].id] | unique[]' <<<"$status"
}

[[ ${1-} == idle && $# -le 2 ]] || fail "usage: $0 idle [demo-dir]"
if (( $# == 2 )); then
    demo_dir=$2
    if [[ ${demo_dir##*/} != airspace-dashboard.???????? ]] || ! is_session "$demo_dir"; then
        fail "no demo daemon at $demo_dir"
    fi
else
    demo_dir=
    for candidate in "${TMPDIR:-/tmp}"/airspace-dashboard.????????; do
        if [[ -f $candidate/ready ]] && is_session "$candidate"; then
            [[ -z $demo_dir ]] || fail 'multiple demo sessions found, pass the printed demo directory'
            demo_dir=$candidate
        fi
    done
    [[ -n $demo_dir ]] || fail 'no active demo daemon found'
fi

export AIRSPACE_STATE_DIR=$demo_dir/state
export AIRSPACE_SOCKET=$demo_dir/aspc.sock
export AIRSPACE_CONFIG=$demo_dir/machine.toml
aspc=$(<"$demo_dir/aspc.path")
[[ -x $aspc ]] || fail "aspc is unavailable at $aspc"

requests=$(active_requests) || fail 'could not list demo requests'
if [[ -n $requests ]]; then
    while IFS= read -r id; do
        timeout 2s "$aspc" cancel "$id" >/dev/null 2>&1 || true
    done <<<"$requests"
fi

end=$((SECONDS + 8))
while :; do
    requests=$(active_requests) || fail 'could not confirm demo cancellation'
    [[ -n $requests ]] || break
    if (( SECONDS >= end )); then
        fail "demo requests still active: ${requests//$'\n'/, }"
    fi
    sleep 0.2
done
