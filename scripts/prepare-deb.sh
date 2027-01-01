#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "Usage: $0 <deb path> [output deb path]" >&2
  exit 1
fi

input=$(realpath "$1")

if [ ! -f "$input" ]; then
  echo "Debian package not found: $1" >&2
  exit 1
fi

if [ "$#" -eq 2 ]; then
  output_arg=$2
  mkdir -p "$(dirname -- "$output_arg")"
  output="$(realpath "$(dirname -- "$output_arg")")/$(basename -- "$output_arg")"
else
  output=$input
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT

cd "$workdir"

ar t "$input" > members.txt
debian_binary=$(grep -Fx -m 1 'debian-binary' members.txt || true)
control_tar=$(grep -E '^control\.tar\.gz$' members.txt | head -n 1 || true)
data_tar=$(grep -E '^data\.tar\.gz$' members.txt | head -n 1 || true)

if [ -z "$debian_binary" ] || [ -z "$control_tar" ] || [ -z "$data_tar" ]; then
  echo "Unsupported Debian package layout in $input" >&2
  exit 1
fi

ar x "$input" "$debian_binary" "$control_tar" "$data_tar"

tar -tzf "$control_tar" > "$workdir/control.list"

mkdir -p control data
tar -xzf "$control_tar" -C control
tar -xzf "$data_tar" -C data

"$script_dir/normalize-desktop-entry.sh" "$workdir/data/usr/share/applications"

control_prefix=''
if grep -Eq '^\./' "$workdir/control.list"; then
  control_prefix='./'
fi

existing_md5sums=$(grep -E '(^|/)md5sums$' "$workdir/control.list" | head -n 1 || true)
md5sums_member=${existing_md5sums:-${control_prefix}md5sums}
md5sums_path=${md5sums_member#./}

md5sums_mode=0644
if [ -f "$workdir/control/$md5sums_path" ]; then
  md5sums_mode=$(stat -c '%a' "$workdir/control/$md5sums_path")
fi

rm -f "$workdir/control/$md5sums_path"
(
  cd "$workdir/data"
  LC_ALL=C find . -type f -printf '%P\0' | LC_ALL=C sort -z | xargs -0 md5sum
) > "$workdir/control/$md5sums_path"
chmod "$md5sums_mode" "$workdir/control/$md5sums_path"

if [ -z "$existing_md5sums" ]; then
  printf '%s\n' "$md5sums_member" >> "$workdir/control.list"
fi

# Ensure every regular file and symlink extracted from the original control
# archive is represented in the rebuilt archive, even if the original listing
# used directory entries, ./ prefixes, or a different member order.
while IFS= read -r -d '' relative_path; do
  if ! grep -Fxq -e "$relative_path" -e "./$relative_path" "$workdir/control.list"; then
    printf '%s\n' "${control_prefix}${relative_path}" >> "$workdir/control.list"
  fi
done < <(cd "$workdir/control" && find . -mindepth 1 \( -type f -o -type l \) -printf '%P\0' | LC_ALL=C sort -z)

mapfile -t data_entries < <(cd "$workdir/data" && find . -mindepth 1 -maxdepth 1 -printf '%f\n' | LC_ALL=C sort)
if [ "${#data_entries[@]}" -eq 0 ]; then
  echo "Debian package data directory is empty" >&2
  exit 1
fi

tar -czf "$workdir/new_data.tar.gz" --owner=0 --group=0 --numeric-owner -C "$workdir/data" "${data_entries[@]}"
tar -czf "$workdir/new_control.tar.gz" --owner=0 --group=0 --numeric-owner --no-recursion -C "$workdir/control" -T "$workdir/control.list"

mv "$workdir/new_data.tar.gz" "$workdir/$data_tar"
mv "$workdir/new_control.tar.gz" "$workdir/$control_tar"

if ! tar -tzf "$workdir/$control_tar" > "$workdir/rebuilt_control.list"; then
  echo "Failed to read rebuilt package control archive" >&2
  exit 1
fi
if [ "$(cat "$workdir/control.list")" != "$(cat "$workdir/rebuilt_control.list")" ]; then
  echo "Rebuilt control archive does not preserve all original control metadata" >&2
  exit 1
fi

if ! (cd "$workdir" && tar -xzOf "$control_tar" "$md5sums_member") | (cd "$workdir/data" && md5sum -c - >/dev/null); then
  echo "Regenerated md5sums do not match package data" >&2
  exit 1
fi

if ! tar -tzf "$workdir/$data_tar" > "$workdir/data.list"; then
  echo "Failed to read rebuilt package data" >&2
  exit 1
fi

if ! grep -Fxq 'usr/share/applications/music-player.desktop' "$workdir/data.list"; then
  echo "Normalized desktop entry is missing from package data" >&2
  exit 1
fi

if grep -Fxq 'usr/share/applications/Music Player.desktop' "$workdir/data.list"; then
  echo "Old desktop entry is still present in package data" >&2
  exit 1
fi

rm -f "$workdir/out.deb"
ar rc "$workdir/out.deb" "$debian_binary" "$control_tar" "$data_tar"

if [ ! -s "$workdir/out.deb" ]; then
  echo "Failed to rebuild Debian package" >&2
  exit 1
fi

expected_members=$(printf '%s\n' "$debian_binary" "$control_tar" "$data_tar")
actual_members=$(ar t "$workdir/out.deb")
if [ "$actual_members" != "$expected_members" ]; then
  echo "Rebuilt Debian package has unexpected archive members" >&2
  exit 1
fi

mkdir -p "$(dirname -- "$output")"
install -m 0644 "$workdir/out.deb" "$output"
