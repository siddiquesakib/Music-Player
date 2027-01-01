#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "Usage: $0 <AppDir>" >&2
  exit 1
fi

appdir=$1

if [ ! -d "$appdir" ]; then
  echo "AppDir not found: $appdir" >&2
  exit 1
fi

appdir=$(realpath "$appdir")
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

"$script_dir/normalize-desktop-entry.sh" "$appdir/usr/share/applications"

while IFS= read -r -d '' entry; do
  if [ "$(basename -- "$entry")" = "music-player.desktop" ]; then
    continue
  fi
  rm -f -- "$entry"
done < <(find "$appdir" -maxdepth 1 \( -type f -o -type l \) -name '*.desktop' -print0)

ln -sfn "usr/share/applications/music-player.desktop" "$appdir/music-player.desktop"

icon_rel=""
for size in 512 384 256 192 128; do
  candidate="usr/share/icons/hicolor/${size}x${size}/apps/music-player.png"
  if [ -f "$appdir/$candidate" ]; then
    icon_rel=$candidate
    break
  fi
done

if [ -z "$icon_rel" ]; then
  echo "No suitable high-resolution music-player icon found in $appdir" >&2
  exit 1
fi

ln -sfn "$icon_rel" "$appdir/music-player.png"
ln -sfn "music-player.png" "$appdir/.DirIcon"

if [ "$(readlink "$appdir/music-player.desktop")" != "usr/share/applications/music-player.desktop" ]; then
  echo "AppDir root desktop symlink is incorrect" >&2
  exit 1
fi

if [ "$(readlink "$appdir/.DirIcon")" != "music-player.png" ]; then
  echo "AppDir .DirIcon symlink is incorrect" >&2
  exit 1
fi

if [ ! -f "$appdir/.DirIcon" ]; then
  echo "AppDir .DirIcon target does not exist" >&2
  exit 1
fi
