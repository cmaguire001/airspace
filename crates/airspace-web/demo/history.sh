#!/usr/bin/env bash
set -euo pipefail

if (( $# != 1 )) || [[ -z $1 ]]; then
    printf 'Usage: %s STATE_DIR\n' "$0" >&2
    exit 1
fi

umask 077
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/repo" && pwd -P)
exec python3 - "$1" "$repo" <<'PY'
import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

state = Path(sys.argv[1])
state.mkdir(mode=0o700, parents=True, exist_ok=True)
now = datetime.now(timezone.utc).replace(microsecond=0) - timedelta(seconds=1)
repo = sys.argv[2]
memory_bytes = 60 * 1024**3


def stamp(time):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ")


def write(name, rows):
    with (state / name).open("x", encoding="utf-8") as stream:
        for row in rows:
            print(json.dumps(row, separators=(",", ":")), file=stream)


def usage_rows():
    for hour in range(168):
        time = now - timedelta(hours=167 - hour)
        busy = 2 + (hour * 7 % 11) / 3
        if 8 <= time.hour < 21:
            busy += 7 + (hour * 13 % 19) / 2
        yield dict(
            ts=stamp(time), threads=32, busy_avg=busy, busy_max=busy + 2,
            mem_total=memory_bytes, mem_available_min=memory_bytes // 2,
            psi_mem_some_avg60=0.01, running=round(busy / 4), queued=hour % 3,
            mode="desk", enforcement="advisory",
        )


def gate_record(finished, day, run):
    gate_id = f"g-demo-{day}-{run}"
    wall = 128_000 + 12_000 * run + 3_000 * day
    shards = [
        dict(
            shard=index, of=3, serial=False, units=[unit], threads=1,
            attempts=1, outcome="passed", exit_code=0, duration_ms=duration,
            log=str(state / "runs" / gate_id / f"shard-{index}.log"),
            peak_bytes=48 * 1024**2, waits=[],
        )
        for index, (unit, duration) in enumerate(
            [("units/slow.sh", 120_000 + day * 1_000),
             ("checks/integration", 96_000 + run * 2_000),
             ("checks/compile", 60_000 + day * 2_000)],
            start=1,
        )
    ]
    result = dict(
        type="gate_result", proto=1, id=gate_id, repo=repo, gate="compile",
        outcome="passed", exit_code=0,
        submitted_at=stamp(finished - timedelta(milliseconds=wall)),
        finished_at=stamp(finished), wall_ms=wall, waited_ms=0,
        steps=[dict(step="compile", outcome="passed", needs=[], wall_ms=wall,
                    shards=shards, guard=[])],
        serial_proposals=[], serial_written=False, lint=[], resource_interruptions=[],
    )
    return dict(type="request_finished", ts=stamp(finished), result=result)


ledger, waits, decisions = [], [], []
for day in range(6, -1, -1):
    time = now - timedelta(days=day)
    if day in (1, 3, 5):
        held = time - timedelta(hours=5)
        ledger.append(dict(type="hold_set", ts=stamp(held), purpose="build", threads=8,
                           until=stamp(held + timedelta(hours=2))))
    for run in range(3):
        ledger.append(gate_record(time - timedelta(minutes=(2 - run) * 20), day, run))
    for index, reason in enumerate(("resource:database", "cpu")):
        waits.append(dict(
            ts=stamp(time), event="admit", id=f"g-demo-{day}-0",
            job=f"demo-{day}-{index}", kind="shard", repo=repo, gate="compile",
            step="compile", shard=index + 1, reason=reason, detail=reason,
            position=1, queue_depth=2, busy_threads=16.0, threads=32,
            mem_available=memory_bytes // 2, mode="desk",
            waited_ms=(1 + (day * 3 + index * 5) % 11) * 36_000,
        ))
    for index, would in enumerate(("wait", "pause", "stop" if day in (2, 5) else "admit")):
        decisions.append(dict(
            ts=stamp(time), kind="admit" if would == "wait" else would,
            would=would, enforced=False, job=f"demo-memory-{day}-{index}",
            repo=repo, step="compile", mem_available=memory_bytes // 2,
            cushion=4 * 1024**3, growth_sum=0, estimate=2 * 1024**3,
            psi_some=0.06, psi_full=0.02, detail="demo memory decision",
        ))

# Historical results belong in an archive so engine recovery only sees live requests.
write("ledger.demo.jsonl", (dict(v=1, rec=record) for record in ledger))
write("utilisation.jsonl", usage_rows())
write("waits.jsonl", waits)
write("decisions.jsonl", decisions)
PY
