#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
route="$here/../hooks/route.sh"
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
fail=0

check() {
  if [ "$2" = ok ]; then
    printf 'ok   %s\n' "$1"
  else
    printf 'FAIL %s\n' "$1" >&2
    fail=1
  fi
}

if [ -x "$route" ]; then check "route.sh is executable" ok; else check "route.sh is executable" no; fi

mkdir "$work/empty" "$work/fake" "$work/out"
printf '%s' '{"tool_name":"Bash","tool_input":{"command":"cargo test","description":"a\\b"}}
{"second":"line"}' >"$work/input"

env -i PATH="$work/empty" /bin/sh "$route" <"$work/input" >"$work/out/stdout" 2>"$work/out/stderr" && status=0 || status=$?
if [ "$status" -eq 0 ]; then check "no aspc: exits 0" ok; else check "no aspc: exits 0 (got $status)" no; fi
if [ ! -s "$work/out/stdout" ]; then check "no aspc: stdout empty" ok; else check "no aspc: stdout empty" no; fi
if [ ! -s "$work/out/stderr" ]; then check "no aspc: stderr empty" ok; else check "no aspc: stderr empty" no; fi

cat >"$work/fake/aspc" <<'FAKE'
#!/bin/sh
printf '%s\n' "$@" >"$FAKE_OUT/args"
cat >"$FAKE_OUT/stdin"
printf '%s' "$FAKE_REPLY"
exit "${FAKE_STATUS:-0}"
FAKE
chmod +x "$work/fake/aspc"

reply='{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":{"command":"aspc run -- cargo test"}}} \n  tail'
FAKE_OUT="$work/out" FAKE_REPLY="$reply" PATH="$work/fake:$PATH" /bin/sh "$route" <"$work/input" >"$work/out/stdout" 2>"$work/out/stderr" && status=0 || status=$?
if [ "$status" -eq 0 ]; then check "aspc on PATH: exits 0" ok; else check "aspc on PATH: exits 0 (got $status)" no; fi

printf 'hook\npre-tool-use\n' >"$work/expected-args"
if cmp -s "$work/out/args" "$work/expected-args"; then check "aspc on PATH: runs aspc hook pre-tool-use" ok; else check "aspc on PATH: runs aspc hook pre-tool-use" no; fi
if cmp -s "$work/out/stdin" "$work/input"; then check "aspc on PATH: stdin reaches aspc unchanged" ok; else check "aspc on PATH: stdin reaches aspc unchanged" no; fi
printf '%s' "$reply" >"$work/expected-stdout"
if cmp -s "$work/out/stdout" "$work/expected-stdout"; then check "aspc on PATH: stdout returned unchanged" ok; else check "aspc on PATH: stdout returned unchanged" no; fi

FAKE_OUT="$work/out" FAKE_REPLY="" FAKE_STATUS=3 PATH="$work/fake:$PATH" /bin/sh "$route" <"$work/input" >/dev/null 2>&1 && status=0 || status=$?
if [ "$status" -eq 3 ]; then check "aspc on PATH: aspc's exit status is kept" ok; else check "aspc on PATH: aspc's exit status is kept (got $status)" no; fi

exit "$fail"
