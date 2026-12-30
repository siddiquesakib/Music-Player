# My Music Player

A local-first desktop music player for FLAC and WAV libraries, built with React + Vite and Tauri 2 (Rust, Symphonia, CPAL, SQLite). It is designed for offline use: metadata, artwork, library data, and lyrics stay on the local machine.

## Overview and supported formats

- **Playback formats:** FLAC and WAV only.
- **Library:** local folders, embedded metadata and artwork, albums, artists, search, filters, sorting, playlists, persistent queue, shuffle, repeat, playback session restoration, and volume persistence.
- **Lyrics:** local-only embedded lyrics (FLAC tags and WAV ID3 USLT/SYLT), local `.lrc`/`.txt` sidecars, imported/edited/removed user lyrics, per-track synchronization offsets, and coverage diagnostics.
- **Audio and diagnostics:** CPAL output device selection with fallback, playback diagnostics, engine health, and lyrics coverage audit.
- **Desktop interaction:** keyboard shortcuts, responsive layout, confirmation dialogs, and local backup/restore.
- **Backup format:** versioned `.mmpbackup` files containing the SQLite library database and application-managed artwork. Original music files are never included, overwritten, or deleted.

No online lyrics retrieval is implemented. Playback is not claimed to be bit-perfect. The application does not resample or modify source files.

## Linux requirements

Development and release builds are currently validated on Linux (Arch Linux shown below):

- Rust stable toolchain and Cargo
- Node.js 20+ and npm
- Tauri 2 Linux dependencies: `webkit2gtk-4.1`, `librsvg`, `base-devel`
- ALSA development library (`alsa-lib`) for CPAL audio output
- A working PipeWire/ALSA/PulseAudio-compatible output device for audible playback

Runtime `.deb` dependency metadata includes `libasound2`, `libwebkit2gtk-4.1-0`, and `libgtk-3-0`.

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

## Production build and `.deb` installation

Build the release binary and configured Linux package:

```bash
npm run tauri build
```

The default bundle target is `deb`. On a clean checkout the package is written to:

```text
src-tauri/target/release/bundle/deb/My Music Player_0.1.0_amd64.deb
```

On the current development machine Cargo uses a shared target cache, so the validated package is at:

```text
/home/ts/.cache/my-music-player-target/release/bundle/deb/My Music Player_0.1.0_amd64.deb
```

The release build is stripped via the Cargo release profile. Building packages does not install or overwrite the application system-wide. To install a generated `.deb` package later, run your package manager explicitly, for example:

```bash
sudo dpkg -i "My Music Player_0.1.0_amd64.deb"
```

The package installs the executable `/usr/bin/my-music-player`, desktop entry, and icons under `/usr/share/`. To build only the release executable without packaging:

```bash
npm run tauri build -- --no-bundle
```

### AppImage status

An AppImage can be requested with `npm run tauri build -- --bundles appimage`, but it requires a compatible `linuxdeploy`/`strip` toolchain. On the current Arch Linux environment, the downloaded AppImage bundler failed while stripping system libraries containing `.relr.dyn` sections. AppImage is not a validated release target. The `.deb` package is the supported Linux release artifact.

### Platform status

Windows and macOS release builds are not validated. Do not claim support for those platforms without building and testing them.

## Application data location

Application data is stored under the Tauri app-data directory for identifier `com.ts.my-music-player`. On Linux this is typically:

```text
~/.local/share/com.ts.my-music-player/
```

Contents include:

- `library.sqlite3` — SQLite library database (schema version 4), including folders, tracks, playlists, queue, settings, playback session, imported lyrics, and lyrics sync offsets
- `artwork/` — content-addressed embedded artwork extracted from music files
- `backups/` — pre-restore safety backups created automatically before a restore

The identifier is kept unchanged across releases so existing application data remains compatible. Library scans and metadata reads open music files read-only; library management never deletes music files on disk.

## Backup and restore

Use **Settings → Backup & Data**:

1. **Create backup…** opens a native save dialog and writes a versioned `.mmpbackup` archive.
2. **Choose backup to restore…** opens a native open dialog, validates the archive structure, checksums, SQLite integrity, schema version, required tables, and foreign keys, then shows a confirmation dialog.
3. On confirmation, a pre-restore safety backup of the current database and artwork is created first. The restored database and artwork are then replaced with rollback protection; music files are never touched.
4. The application reloads after a successful restore.

Backups include the SQLite database (library, playlists, queue, playback session, settings, imported lyrics, sync offsets) and application-managed artwork. They do not include original music files. A cancelled backup or restore dialog performs no write.

## Troubleshooting

- **No audio output / device unavailable:** Check the selected device in **Settings → Playback** and open **Diagnostics**. The app falls back to the system default if a saved device is missing and reports the fallback. Verify PipeWire/ALSA/PulseAudio and the output device outside the app.
- **Playback skips or fails on a file:** Check that the file is a readable FLAC/WAV file and still present. Missing or corrupt files produce structured errors and the queue recovery logic skips them safely. Use **Settings → Library → Check music files** for a read-only availability report.
- **Music folder moved or disconnected:** Reconnect or restore the folder path, then use **Rescan**. If a folder root is inaccessible, the scan reports it and preserves existing library records instead of deleting them.
- **Lyrics missing or not synchronized:** Use **Diagnostics → Lyrics Coverage Audit** to distinguish embedded synced/plain lyrics, user lyrics, local `.lrc`/`.txt` files, identity mismatches, parse failures, empty tags, and genuinely missing local lyrics. Lyrics are local-only; there is no online lookup.
- **Backup restore rejected:** The restore dialog reports validation or filesystem failures. The current data remains in place when validation or staging fails; if a replacement step fails, rollback restores the previous database and artwork. A pre-restore safety backup is retained under `backups/`.
- **Application fails to start:** Startup errors include a descriptive message about whether the audio engine or library database could not be opened. Check that the app-data directory is writable and that `library.sqlite3` is a valid database; do not delete the database if you need its data.
- **Older/newer database schema:** The app migrates older supported schemas without discarding data and refuses to modify a database created by a newer unsupported schema version.

## Known limitations and validation notes

- FLAC and WAV playback only; no online lyrics or metadata services; no bit-perfect playback claim.
- AppImage is not validated in the current environment; `.deb` is the supported Linux release package.
- Windows and macOS packages are not validated.
- Automated tests cover Rust backend behavior, persistence, backup/restore safety, lyrics parsing/matching, audio engine logic, frontend pure logic, and source/UI contracts. They do not replace manual GUI layout checks, native dialog checks, or audible hardware playback checks.
- Manual acceptance testing is still required for real audio output, PipeWire/ALSA device switching, native dialogs, and visual layout at 800×600, 1024×768, 1366×768, and 1920×1080.
