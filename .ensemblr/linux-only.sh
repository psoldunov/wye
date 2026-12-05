#!/bin/sh
# Runs a command of the Ensemblr run scripts (settings.toml) on Linux. The
# flake has no dev shell or package for any other system, so elsewhere this
# says so instead.
#
#   .ensemblr/linux-only.sh COMMAND [ARGS...]
#
# Exit: COMMAND's, or 1 on another system.
if [ "$(uname -s)" != Linux ]; then
  echo "Wye builds on Linux only: run this on a Linux machine" >&2
  exit 1
fi
exec "$@"
