#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <AppDir> <AppImage output path>" >&2
  exit 1
fi

appdir=$1
output=$2
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

if [ ! -d "$appdir/usr/lib" ]; then
  echo "AppDir is missing usr/lib: $appdir" >&2
  exit 1
fi

appdir=$(realpath "$appdir")

for library in libwayland-client libwayland-cursor libwayland-egl libwayland-server; do
  find "$appdir/usr/lib" \( -type f -o -type l \) -name "${library}.so*" -delete
done

remaining=$(find "$appdir/usr/lib" \( -type f -o -type l \) \( \
  -name 'libwayland-client.so*' -o \
  -name 'libwayland-cursor.so*' -o \
  -name 'libwayland-egl.so*' -o \
  -name 'libwayland-server.so*' \
\) -print -quit)
if [ -n "$remaining" ]; then
  echo "Bundled Wayland libraries remain in AppDir: $remaining" >&2
  exit 1
fi

"$script_dir/normalize-appimage-appdir.sh" "$appdir"

plugin=${LINUXDEPLOY_PLUGIN_APPIMAGE:-}
if [ -z "$plugin" ]; then
  cache_dir="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
  plugin="$cache_dir/linuxdeploy-plugin-appimage.AppImage"
  if [ ! -f "$plugin" ]; then
    plugin=$(find "$cache_dir" -maxdepth 2 -type f -name 'linuxdeploy-plugin-appimage*.AppImage' -print -quit 2>/dev/null || true)
  fi
fi
if [ -z "$plugin" ] || [ ! -f "$plugin" ]; then
  echo "linuxdeploy-plugin-appimage.AppImage was not found in the Tauri cache; set LINUXDEPLOY_PLUGIN_APPIMAGE" >&2
  exit 1
fi

plugin=$(realpath "$plugin")

chmod -R a+rX "$appdir"

workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT

(
  cd "$workdir"
  APPIMAGE_EXTRACT_AND_RUN=1 "$plugin" --appdir "$appdir"
)

new_appimage=$(find "$workdir" -maxdepth 1 -type f -name '*.AppImage' -print -quit)
if [ -z "$new_appimage" ] || [ ! -s "$new_appimage" ]; then
  echo "AppImage plugin did not produce an AppImage" >&2
  exit 1
fi

mkdir -p "$(dirname "$output")"
install -m 0755 "$new_appimage" "$output"
