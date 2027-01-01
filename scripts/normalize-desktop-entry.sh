#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "Usage: $0 <applications directory>" >&2
  exit 1
fi

applications_dir=$1

if [ ! -d "$applications_dir" ]; then
  echo "Applications directory not found: $applications_dir" >&2
  exit 1
fi

shopt -s nullglob
desktop_files=("$applications_dir"/*.desktop)
shopt -u nullglob

if [ "${#desktop_files[@]}" -ne 1 ]; then
  echo "Expected exactly one desktop entry in $applications_dir, found ${#desktop_files[@]}" >&2
  exit 1
fi

source_file=${desktop_files[0]}
target_file="$applications_dir/music-player.desktop"

if [ "$source_file" != "$target_file" ]; then
  mv -- "$source_file" "$target_file"
fi

required_lines=(
  "Type=Application"
  "Name=Music Player"
  "Exec=music-player"
  "Icon=music-player"
  "StartupWMClass=music-player"
)

for line in "${required_lines[@]}"; do
  if ! grep -Fxq -- "$line" "$target_file"; then
    echo "Desktop entry $target_file is missing required line: $line" >&2
    exit 1
  fi
done
