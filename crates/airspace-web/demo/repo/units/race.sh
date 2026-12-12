#!/usr/bin/env bash
set -euo pipefail

# Attempts of one gate share a parent directory, including the isolated guard rerun.
lock=${AIRSPACE_TMPDIR:?}/../race-peer.lock
case ${1-} in
    units/slow.sh)
        exec flock "$lock" sleep 4
        ;;
    units/race.sh)
        exec 9>"$lock"
        for ((attempt = 0; attempt < 30; attempt++)); do
            if flock --nonblock --conflict-exit-code 42 9; then
                flock --unlock 9
            else
                result=$?
                if (( result != 42 )); then
                    exit "$result"
                fi
                printf 'Race reproduced beside another shard\n' >&2
                exit 1
            fi
            sleep 0.1
        done
        printf 'Passed alone\n'
        ;;
    *)
        printf 'Expected a demo race unit\n' >&2
        exit 2
        ;;
esac
