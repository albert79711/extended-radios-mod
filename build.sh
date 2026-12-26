#!/usr/bin/env bash
# Stable repository entrypoint. See scripts/build-plugin.sh for details.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$root/scripts/build-plugin.sh" "$@"
