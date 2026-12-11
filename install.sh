#!/bin/sh
# Installs salir, as `make` built it in dist/: the program and CEF's files (copied)
# in a folder of their own, $PREFIX/lib/salir-versions/<when>/, $PREFIX/lib/salir a
# link to it; a link to the program in $PREFIX/bin/, the plugin header in
# $PREFIX/include/. PREFIX: ~/.local unless set.
#
# A salir running keeps its version's files: they're taken away only once no process
# uses them (its program, its libraries mapped: /proc), here at the next install.
# (Taken away under it, a salir running couldn't start its pages' processes, and
# crashed: libcef.so gone.)
#
#   ./install.sh                 (make install)
#   ./install.sh --uninstall     (make uninstall)
set -e
cd "$(dirname "$0")"
PREFIX="${PREFIX:-$HOME/.local}"
lib="$PREFIX/lib/salir"
versions="$PREFIX/lib/salir-versions"

# Whether a process (ours: the ones /proc lets us read) runs from, or has mapped, a file in $1.
in_use() {
  for proc in /proc/[0-9]*; do
    case "$(readlink "$proc/exe" 2>/dev/null)" in "$1"/*) return 0 ;; esac
    grep -qF " $1/" "$proc/maps" 2>/dev/null && return 0
  done
  return 1
}

# The versions no longer current, and not in use, taken away; those in use said.
tidy() {
  current="$(readlink -f "$lib" 2>/dev/null || true)"
  for old in "$versions"/*/; do # (names of their own: a function's are the script's)
    [ -d "$old" ] || continue
    # (As the link's read, and as /proc has it: whole, its links followed. With a link on the way
    # to $PREFIX (a home elsewhere) neither matched: the version just installed was taken away.)
    old="$(readlink -f "${old%/}")"
    [ "$old" = "$current" ] && continue
    if in_use "$old"; then
      echo "salir: kept $old (in use: taken away at a later install)"
    else
      rm -rf "$old"
    fi
  done
}

if [ "${1:-}" = --uninstall ]; then
  rm -f "$lib" "$PREFIX/bin/salir" "$PREFIX/include/salir.h"
  tidy
  rmdir "$versions" 2>/dev/null || true
  echo "salir removed from $PREFIX"
  exit 0
fi

[ -x dist/salir ] || { echo "No dist/salir: run make first" >&2; exit 1; }
mkdir -p "$versions" "$PREFIX/bin" "$PREFIX/include"
# (An install from before versions: its folder moved in with them, not taken away: a salir
# running from it keeps it, moved.)
if [ -d "$lib" ] && [ ! -L "$lib" ]; then
  mv "$lib" "$versions/$(date +%Y%m%d-%H%M%S)-before"
fi
rm -rf "$lib.old" "$lib.new" # (left by the installs of before)
v="$versions/$(date +%Y%m%d-%H%M%S)-$$"
mkdir -p "$v"
for f in dist/*; do
  case "$(basename "$f")" in
    salir-particles*|plugins|extensions) ;; # (the examples: not the engine; extensions/: CEF makes it as it runs)
    *) cp -rL "$f" "$v/" ;;
  esac
done
# (The link swapped in at once: a new one beside it, renamed over it.)
ln -sfn "$v" "$lib.link"
mv -T "$lib.link" "$lib"
ln -sfn "$lib/salir" "$PREFIX/bin/salir"
cp include/salir.h "$PREFIX/include/salir.h"
tidy
echo "salir installed: $PREFIX/bin/salir ($(du -sh "$v" | cut -f1) in $v)"
