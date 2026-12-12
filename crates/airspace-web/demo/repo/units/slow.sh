#!/usr/bin/env bash
set -euo pipefail

case ${AIRSPACE_SHARD:?} in
    1) seconds=$1 ;;
    2) seconds=$2 ;;
    *) exit 2 ;;
esac
printf '%s shard %s/%s · %s · sleeping %ss\n' \
    "${AIRSPACE_STEP:?}" "$AIRSPACE_SHARD" "${AIRSPACE_SHARDS:?}" "$3" "$seconds"
exec sleep "$seconds"
