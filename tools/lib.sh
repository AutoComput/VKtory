# Sourced by the scripts in tools/: loads the configuration and defines small helpers.
# shellcheck shell=bash
VKTORY_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VKTORY_CONFIG=${VKTORY_CONFIG:-$VKTORY_ROOT/vktory.conf}
if [ ! -f "$VKTORY_CONFIG" ]; then
    echo "no configuration at $VKTORY_CONFIG: copy tools/vktory.example.conf there and set your paths" >&2
    exit 1
fi
# shellcheck source=vktory.example.conf
. "$VKTORY_CONFIG"
export VKTORY_ROOT VKTORY_GAME_DIR VKTORY_TITLE_EXE VKTORY_PROTON VKTORY_DATA VKTORY_PREFIX VKTORY_RUNS VKTORY_BIN VKTORY_JOBS VKTORY_LOCK

# heavy <label> <command...>: a CPU-heavy job (build, whole-store translation), through the build
# lock when VKTORY_LOCK=1, always at low priority.
heavy() {
    if [ "${VKTORY_LOCK:-0}" = 1 ]; then
        "$VKTORY_ROOT/tools/lock.sh" build "$@"
    else
        shift
        nice -n 19 ionice -c3 "$@"
    fi
}

# need <path> <what>: fail loudly when a required file is missing.
need() {
    [ -e "$1" ] || { echo "missing $2: $1" >&2; exit 1; }
}
