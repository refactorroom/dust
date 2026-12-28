#!/usr/bin/env bash
set -euo pipefail

# Both suites use the real /proc activity checks. Isolate test processes from
# unrelated runner services that disallow inspection. Drop privileges before
# executing Cargo or any repository code inside the namespace.
exec sudo -n /usr/bin/unshare --pid --fork --mount-proc --kill-child \
    /usr/bin/setpriv --reuid="$(id -u)" --regid="$(id -g)" --init-groups --no-new-privs \
    /usr/bin/env HOME="$HOME" USER="$(id -un)" PATH="$PATH" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    cargo test --locked "$@"
