#!/usr/bin/env bash
# save.sh <backup|restore|add|list> [name] [source]: keep named copies of the title's save folder.
#
# The title's saves live in the Proton prefix, outside the repo; a measurement run must start from
# the same point every time (docs/SCENES.md). Copies live under VKTORY_DATA/saves-backup/<name>.
#   backup <name>               copy the current saves to <name>
#   restore <name>              replace the current saves with <name>
#   add <name> <zip-or-dir>     store a save (an archive or a folder) as <name>; the current saves stay
#   list                        the stored names
# `play.sh` with VKTORY_SAVE=<name> restores <name> for one run and puts the saves from before back.
set -euo pipefail
. "$(dirname "$0")/lib.sh"
BACKUPS="$VKTORY_DATA/saves-backup"
OP=${1:?save.sh <backup|restore|add|list> [name] [source]}
NAME=${2:-}

# The save folder: <prefix>/pfx/drive_c/users/steamuser/AppData/Local/victory/data/<title id>/saves
# (docs/learnings/save.md). Exactly one title's folder is expected; anything else stops here.
saves_dir() {
    local found=("$VKTORY_PREFIX"/pfx/drive_c/users/steamuser/AppData/Local/victory/data/*/saves)
    if [ "${#found[@]}" -ne 1 ] || [ ! -d "${found[0]}" ]; then
        echo "expected one title save folder under $VKTORY_PREFIX/pfx/.../victory/data/*/saves, found: ${found[*]}" >&2
        [ -d "${found[0]}" ] || echo "(start the title once so it creates its save folder)" >&2
        exit 1
    fi
    printf '%s\n' "${found[0]}"
}

need_name() { [ -n "$NAME" ] || { echo "save.sh $OP <name>" >&2; exit 2; }; }

case "$OP" in
    backup)
        need_name
        SAVES=$(saves_dir)
        mkdir -p "$BACKUPS"
        rm -rf "${BACKUPS:?}/$NAME"
        cp -a "$SAVES" "$BACKUPS/$NAME"
        echo "saved $SAVES -> $BACKUPS/$NAME"
        ;;
    restore)
        need_name
        need "$BACKUPS/$NAME" "save copy $NAME (save.sh list)"
        SAVES=$(saves_dir)
        rm -rf "$SAVES"
        cp -a "$BACKUPS/$NAME" "$SAVES"
        echo "restored $BACKUPS/$NAME -> $SAVES"
        ;;
    add)
        need_name
        SRC=${3:?save.sh add <name> <zip-or-dir>}
        need "$SRC" "the save to add"
        mkdir -p "$BACKUPS"
        rm -rf "${BACKUPS:?}/$NAME"
        mkdir "$BACKUPS/$NAME"
        if [ -d "$SRC" ]; then
            cp -a "$SRC"/. "$BACKUPS/$NAME"/
        else
            unzip -q "$SRC" -d "$BACKUPS/$NAME"
        fi
        echo "stored $SRC as $NAME (use it with save.sh restore $NAME or VKTORY_SAVE=$NAME)"
        ;;
    list)
        ls -1 "$BACKUPS" 2>/dev/null || true
        ;;
    *)
        echo "save.sh <backup|restore|add|list> [name] [source]" >&2
        exit 2
        ;;
esac
