# Music Player

A local-first desktop music player for FLAC and WAV libraries, built with React + Vite and Tauri 2 (Rust, Symphonia, CPAL, SQLite). It is designed for offline use: metadata, artwork, library data, playlists, settings, and lyrics stay on the local machine.

## Overview and supported formats

- **Playback formats:** FLAC and WAV only. Other audio formats such as MP3 or M4A are not imported by product scope and are reported as unsupported audio in scan diagnostics.
- **Library:** local folders, embedded metadata and artwork, albums, artists, search, filters, sorting, playlists, persistent queue, shuffle, repeat, playback session restoration, and volume persistence.
- **Multi-select and bulk playlists:** checkboxes in track lists, select-all/clear-selection controls, selected count, and a multi-playlist dialog that can add one or many tracks to multiple playlists without duplicates or reordering existing entries.
- **Usability controls:** sticky compact library search/filter header, compact filters, whole-interface zoom (85%–125%, default 100%, persisted in `player_settings`), and detailed scan diagnostics.
- **Offline library recovery:** removing a folder preserves stable track records, playlist membership/order, queue entries, user lyrics, lyric offsets, and lightweight metadata. Tracks become offline until the same folder is added and rescanned; original music files are never touched.
- **Lyrics:** local-only embedded lyrics (FLAC tags and WAV ID3 USLT/SYLT), local `.lrc`/`.txt` sidecars, SQLite-managed imported/edited/removed user lyrics in `user_lyrics`, per-track synchronization offsets in `lyrics_sync_offsets`, and coverage diagnostics.
- **Audio and diagnostics:** CPAL output device selection with fallback, playback diagnostics, engine health, and lyrics coverage audit.
- **Desktop interaction:** keyboard shortcuts, responsive layout, confirmation dialogs, and local backup/restore.
- **Backup format:** versioned `.mmpbackup` files containing the SQLite library database and application-managed artwork. Original music files are never included, overwritten, or deleted.

No online lyrics retrieval is implemented. Playback is not claimed to be bit-perfect. The application does not resample or modify source files.

## Linux requirements

Development and release builds are validated on Linux (Arch Linux development environment):

- Rust stable toolchain and Cargo
- Node.js 20+ and npm
- Tauri 2 Linux dependencies: `webkit2gtk-4.1`, `librsvg`, `base-devel`
- ALSA development library (`alsa-lib`) for CPAL audio output
- A working PipeWire/ALSA/PulseAudio-compatible output device for audible playback

Runtime `.deb` dependency metadata includes `libasound2`, `libwebkit2gtk-4.1-0`, and `libgtk-3-0`.

### Linux dialog runtime requirements

Native file pickers use the XDG Desktop Portal `org.freedesktop.portal.FileChooser` API. A working XDG Desktop Portal FileChooser backend is required; no specific backend is hardcoded. Examples include KDE Plasma's `plasma-xdg-desktop-portal-kde` and, on Hyprland, `xdg-desktop-portal-hyprland` with a FileChooser backend such as `xdg-desktop-portal-gtk` or `xdg-desktop-portal-kde` selected through the portal configuration.

The dialog plugin may use `zenity` as a fallback when portal calls fail. Install `zenity` where your desktop environment relies on that fallback.

## Development setup and run

From the project root:

```bash
npm install
npm run dev          # frontend only, Vite dev server
npm run tauri dev    # full desktop app with the Rust backend
```

Run the automated checks:

```bash
cargo fmt --check --manifest-path src-tauri/Cargo.toml
cargo check --all-targets --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
npm test
npm run build
```

## Production build and Linux packages

Build the release binary and configured Linux packages:

```bash
npm run tauri build
```

The configured bundle targets are `deb` and `appimage`. On a clean checkout packages are written to:

```text
src-tauri/target/release/bundle/deb/Music Player_0.1.1_amd64.deb
src-tauri/target/release/bundle/appimage/Music Player_0.1.1_amd64.AppImage
```

On the current development machine the validated artifacts are:

```text
src-tauri/target/release/bundle/deb/Music Player_0.1.1_amd64.deb
src-tauri/target/release/bundle/appimage/Music Player_0.1.1_amd64.AppImage
```

The `.deb` release build uses the stripped Cargo release profile. The AppImage was built and launch-smoke-tested on the current Arch Linux environment using `NO_STRIP=true` to avoid the known linuxdeploy `.relr.dyn` stripping incompatibility:

```bash
NO_STRIP=true npm run tauri build -- --bundles appimage
```

An isolated AppImage launch created its Tauri per-user data directory and `library.sqlite3` and remained running without startup errors during the smoke test. Full GUI/hardware playback acceptance remains a manual check.

Building packages does not install or overwrite the application system-wide. To install a generated `.deb` package later, run your package manager explicitly:

```bash
sudo dpkg -i "Music Player_0.1.1_amd64.deb"
```

The package installs `/usr/bin/music-player`, `music-player.desktop` with `Name=Music Player`, `Exec=music-player`, `Icon=music-player`, and `StartupWMClass=music-player`, plus hicolor icons under `/usr/share/icons/hicolor/`. The release workflow normalizes both the `.deb` and AppImage desktop metadata with `scripts/prepare-deb.sh` and `scripts/prepare-appimage.sh`. The AppImage contains the same desktop entry and a high-resolution `.DirIcon`, but AppImages do not install desktop entries themselves; use Gear Lever, AppImageLauncher, appimaged, or a desktop entry with a valid `Icon=` pointing to an installed icon or absolute PNG path. To build only the release executable without packaging:

```bash
npm run tauri build -- --no-bundle
```

### GitHub Actions release workflow

`.github/workflows/release.yml` runs when a GitHub Release is published (and can also be started manually). It installs the Linux build dependencies, builds both the `.deb` and `.AppImage` packages with `NO_STRIP=true` for AppImage, normalizes Linux desktop metadata and icon links, verifies package presence/metadata/checksums, uploads workflow artifacts, and attaches both packages plus `SHA256SUMS-linux.txt` to the published GitHub Release. No release is published or pushed automatically by local development.

### Platform status

Windows and macOS release builds are not validated. Do not claim support for those platforms without building and testing them.

## Application data location and storage overhead

Application data is stored under Tauri's per-user app-data directory for identifier `com.ts.music-player`, resolved via `app.path().app_data_dir()`. On Linux this is typically:

```text
~/.local/share/com.ts.music-player/
```

The application creates the data and artwork directories on first launch. Contents include:

- `library.sqlite3` — SQLite library database (schema version 4) containing:
  - `folders`, `folder_tracks`, and `tracks` with metadata and stable track IDs
  - `playlists` and ordered `playlist_tracks` associations
  - `queue_entries` and persisted queue/playback session settings in `player_settings`
  - `user_lyrics` and `lyrics_sync_offsets`
  - application settings, UI scale, volume, and output preferences in `player_settings`
- `artwork/` — content-addressed embedded artwork extracted from music files
- `backups/` — pre-restore safety backups created automatically before a restore
- User-created `.mmpbackup` archives only where the user chooses with the save dialog

Storage is lightweight: original music files are never copied into the app-data directory. SQLite stores metadata only (roughly a few kilobytes per track), artwork files are deduplicated by content hash, and preserved offline track records remain small metadata rows. Backup archives exist only when requested or when a pre-restore safety backup is created.

On first launch after upgrading from the earlier `com.ts.my-music-player` identity, Music Player performs a one-time, verified migration of existing user data into `~/.local/share/com.ts.music-player/`. The legacy directory is never deleted automatically, and existing data in the new directory is never overwritten; if both directories contain data, a `migration-conflict.txt` report is written with safe manual recovery instructions. Existing `.mmpbackup` archives created by the earlier application remain restorable. The Linux `music-player` Debian package declares `Conflicts` and `Replaces` on `my-music-player` so upgrading removes the old package without touching user data in `$HOME`.

Library scans and metadata reads open music files read-only; library management never deletes music files on disk.

## Library scan diagnostics

The Library toolbar reports diagnostics after every scan and Rescan:

- Total regular files seen and total audio files discovered (recognized audio extensions)
- Supported FLAC/WAV files discovered
- New tracks imported and already-known tracks matched
- Active library track count after the scan, plus preserved offline tracks
- Unsupported audio files (for example MP3, M4A, AAC, OGG) with extension reasons
- Other excluded files/entries (text, artwork, symlinked directories, special files)
- Access/permission errors, decoding/header errors, metadata fallback imports, and database errors
- Per-file excluded/issue details using folder-relative paths rather than full personal paths

The report compares the active database track count with the discovered supported FLAC/WAV count. If a collection has more audio files than the app's active count, inspect the **Unsupported audio files** and other diagnostic counts: unsupported formats are intentionally not imported, while supported FLAC/WAV files with metadata parse failures are still imported with filename fallbacks and reported under metadata fallback issues. Decode/access/database errors are reported separately. If a scan differs unexpectedly, use Rescan and expand **Show excluded files and issues**.

## Multi-select and multi-playlist assignment

Track lists support per-row checkboxes, a header select-all checkbox, and a selection bar showing `N selected of M shown`, **Select all**, **Clear selection**, and **Add to Playlist…**.

- Selecting checkboxes never triggers playback; play remains on the track row itself and existing per-track actions are unchanged.
- Selection is pruned to visible tracks when searching or filtering, so hidden tracks are not added unexpectedly.
- **Add to Playlist…** opens a dialog with checkboxes for every playlist, Select all/Clear selection controls, and Save.
- Save calls the atomic `add_tracks_to_playlists` operation: existing memberships are skipped without duplicates, new tracks append at the end in selected order, and existing playlist ordering is preserved.
- The same dialog works for a single song (track action menu) and multiple selected tracks; it also supports creating a new playlist and adding all target tracks.

## Interface scaling

**Settings → Appearance → Interface scale** adjusts the entire Tauri webview zoom from 85% to 125% in 5% steps, scaling text, icons, buttons, dialogs, spacing, and layout coherently. The default is 100%, with a **Reset to 100%** button. The selected value is persisted as `ui_scale` in `player_settings` and reapplied on startup through the Tauri webview zoom API.

## Folder removal, offline tracks, and playlist recovery

Removing a music folder from the library only removes the folder row and its `folder_tracks` links:

- Original music files are never deleted or modified.
- Track rows are preserved instead of being deleted. A track becomes **offline** when it has no `folder_tracks` membership; this state is derived without a schema migration.
- Playlist membership and saved playlist ordering remain intact because `playlist_tracks` rows reference the preserved track IDs.
- Queue entries, playback session references, imported `user_lyrics`, `lyrics_sync_offsets`, metadata, and referenced artwork are preserved.
- Inaccessible folder rescans preserve existing entries rather than pruning them.
- Lyrics cache entries are not cleared merely by folder removal; they are invalidated on rescan, restore, or lyric edits as needed.
- Offline tracks appear in playlists/queue/details with an **Offline** marker and are excluded from active library browsing, active file-health totals, and active-library lyrics coverage.

The stable track identity is the canonical unique file path in `tracks.path`. When the same folder is added again and rescanned:

- New scan rows upsert by `ON CONFLICT(path) DO UPDATE`, keeping the existing SQLite row ID.
- `folder_tracks` links are recreated for the new folder row.
- Previously offline tracks become active again with the same IDs.
- Existing playlist associations/order, queue entries, user lyrics, offsets, and settings reappear automatically without duplicate tracks or duplicate playlist entries.
- No full-file content hashing is performed on every scan; metadata caching uses path, size, and modification time.

If a file disappears from an active folder during rescan, its track row is similarly preserved as offline metadata rather than cascade-deleting playlist and lyric data; restoring the file at the same path restores the same track identity.

## Backup and restore

Use **Settings → Backup & Data**:

1. **Create backup…** opens a native save dialog and writes a versioned `.mmpbackup` archive.
2. **Choose backup to restore…** opens a native open dialog, validates the archive structure, checksums, SQLite integrity, schema version, required tables, and foreign keys, then shows a confirmation dialog.
3. On confirmation, a pre-restore safety backup of the current database and artwork is created first. The restored database and artwork are then replaced with rollback protection; music files are never touched.
4. The application reloads after a successful restore.

Backups include the SQLite database (library, including offline track metadata, playlists and track associations, queue, playback session, settings, imported lyrics, sync offsets) and application-managed artwork. They do not include original music files. A cancelled backup or restore dialog performs no write.

## Troubleshooting

- **No audio output / device unavailable:** Check the selected device in **Settings → Playback** and open **Diagnostics**. The app falls back to the system default if a saved device is missing and reports the fallback. Verify PipeWire/ALSA/PulseAudio and the output device outside the app.
- **Playback skips or fails on a file:** Check that the file is a readable FLAC/WAV file and still present. Missing or corrupt files produce structured errors and the queue recovery logic skips them safely. Use **Settings → Library → Check music files** for a read-only availability report.
- **Music folder moved or disconnected:** Reconnect or restore the folder path, then use **Rescan**. If a folder root is inaccessible, the scan reports it and preserves existing library records instead of deleting them.
- **Tracks show as Offline in a playlist:** The track's folder was removed from the library. Re-add the same folder and rescan to restore those tracks and their playlist/lyric associations automatically.
- **Library shows fewer songs than your music collection:** Run **Rescan** and inspect the scan diagnostics. The app imports only FLAC and WAV; unsupported audio such as MP3/M4A is listed separately. Supported files with metadata failures are imported with filename fallback and reported; decode/access/database failures are counted with per-file relative-path details.
- **Lyrics missing or not synchronized:** Use **Diagnostics → Lyrics Coverage Audit** to distinguish embedded synced/plain lyrics, user lyrics, local `.lrc`/`.txt` files, identity mismatches, parse failures, empty tags, and genuinely missing local lyrics. Lyrics are local-only; there is no online lookup.
- **Backup restore rejected:** The restore dialog reports validation or filesystem failures. The current data remains in place when validation or staging fails; if a replacement step fails, rollback restores the previous database and artwork. A pre-restore safety backup is retained under `backups/`.
- **Application fails to start:** Startup errors include a descriptive message about whether the audio engine or library database could not be opened. Check that the app-data directory is writable and that `library.sqlite3` is a valid database; do not delete the database if you need its data.
- **Older/newer database schema:** The app migrates older supported schemas without discarding data and refuses to modify a database created by a newer unsupported schema version.

## Known limitations and validation notes

- FLAC and WAV playback only; no online lyrics or metadata services; no bit-perfect playback claim.
- Windows and macOS packages are not validated.
- Automated tests cover Rust backend behavior, persistence, folder removal/recovery, backup/restore safety, lyrics parsing/matching, audio engine logic, frontend pure logic, and source/UI contracts. They do not replace manual GUI layout checks, native dialog checks, or audible hardware playback checks.
- Both `.deb` and `.AppImage` packages were built and inspected on this Arch Linux environment; the AppImage launch smoke initialized app data and stayed running. Manual acceptance testing is still required for real audio output, hardware device switching, native dialogs, multi-selection/bulk playlist workflows, sticky search scrolling, UI scaling at 85%–125%, playlist/offline UI behavior, and visual layout at 800×600, 1024×768, 1366×768, and 1920×1080.
