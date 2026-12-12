#!/bin/sh
command -v aspc >/dev/null 2>&1 || exit 0
exec aspc hook pre-tool-use
