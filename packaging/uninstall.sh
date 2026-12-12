#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: uninstall.sh [--dry-run]" >&2
}

dry_run=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry_run=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "uninstall.sh: unknown argument '$arg'" >&2
      usage
      exit 64
      ;;
  esac
done

bindir=${PREFIX:-$HOME/.local}/bin
unitdir=${SYSTEMD_USER_DIR:-$HOME/.config/systemd/user}

run() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  if [ "$dry_run" -eq 0 ]; then
    "$@"
  fi
}

# A partial install has no loaded unit or no user session; the files must still go.
soft() {
  run "$@" || true
}

soft systemctl --user stop airspace.service
soft systemctl --user disable airspace.service
run rm -f -- "$bindir/aspc" "$bindir/airspaced" "$unitdir/airspace.service"
soft systemctl --user daemon-reload
