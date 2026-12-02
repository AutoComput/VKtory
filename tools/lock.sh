#!/usr/bin/env bash
# lock.sh build|gpu <label> <command...>: run a command under a machine-wide lock (optional).
#
#   build: one CPU-heavy job at a time (cargo builds, whole-store shader translations, test suites),
#          at low priority (nice 19, ionice idle). Several parallel builds on one machine (load 17 on
#          16 cores) made a measurement run's frame times useless.
#   gpu:   one game run on the GPU at a time; with MEASURE=1 it also holds the build lock for the
#          whole run, so no build or translation competes with a measurement.
#
# The lock files live in VKTORY_LOCK_DIR (default ${XDG_RUNTIME_DIR:-/tmp}/vktory-lock). The holder
# (label, pid, start time) is written next to each lock, so a waiting job can say what it waits for.
set -uo pipefail
kind=${1:?usage: lock.sh build|gpu <label> <command...>}
label=${2:?usage: lock.sh build|gpu <label> <command...>}
shift 2
DIR=${VKTORY_LOCK_DIR:-${XDG_RUNTIME_DIR:-/tmp}/vktory-lock}
mkdir -p "$DIR" || exit 1

take() { # take <fd> <name>
    local fd=$1 name=$2 status=0
    # Only the internal descriptor number is interpolated into the command.
    eval 'exec '"$fd"'>"$DIR/$name.lock"' || return 1
    flock --nonblock --conflict-exit-code 75 "$fd" || status=$?
    if [ "$status" = 75 ]; then
        echo "lock.sh: waiting for the $name lock, held by: $(cat "$DIR/$name.holder" 2>/dev/null)" >&2
        flock "$fd" || return 1
    elif [ "$status" != 0 ]; then
        return "$status"
    fi
    echo "$label pid=$$ since=$(date -Is)" > "$DIR/$name.holder"
}

case "$kind" in
build)
    take 9 build || exit $?
    nice -n 19 ionice -c3 "$@" 9>&-
    status=$?
    : > "$DIR/build.holder"
    exit "$status"
    ;;
gpu)
    take 9 gpu || exit $?
    if [ "${MEASURE:-0}" = 1 ]; then
        if ! take 8 build; then
            : > "$DIR/gpu.holder"
            exit 1
        fi
    fi
    "$@" 9>&- 8>&-
    status=$?
    : > "$DIR/gpu.holder"
    [ "${MEASURE:-0}" = 1 ] && : > "$DIR/build.holder"
    exit "$status"
    ;;
*)
    echo "lock.sh: unknown lock '$kind' (build or gpu)" >&2
    exit 2
    ;;
esac
