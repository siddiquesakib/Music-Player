import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  clampSeekStep,
  clampVolumeStep,
  resolveShortcutCommand,
  toggleMuteVolume,
} from "../src/keyboardShortcuts.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

function target(overrides = {}) {
  return {
    tagName: "DIV",
    isContentEditable: false,
    getAttribute: () => null,
    closest: () => null,
    ...overrides,
  };
}

function event(key, overrides = {}) {
  return {
    key,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target: target(),
    ...overrides,
  };
}

test("release baseline versions and identifiers stay consistent", () => {
  const pkg = JSON.parse(read("package.json"));
  const cargo = read("src-tauri/Cargo.toml");
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  assert.equal(pkg.version, "0.1.0");
  assert.match(cargo, /^version = "0\.1\.0"$/m);
  assert.equal(config.version, "0.1.0");
  assert.equal(config.productName, "My Music Player");
  assert.equal(config.identifier, "com.ts.my-music-player");
  assert.equal(config.build.frontendDist, "../dist");
  assert.equal(config.build.devUrl, "http://localhost:1420");
  assert.equal(config.bundle.active, true);
  assert.ok(config.bundle.targets.includes("deb"));
  assert.ok(config.bundle.targets.includes("appimage"));
  assert.equal(config.bundle.category, "Music");
  assert.ok(config.bundle.linux.deb.depends.includes("libasound2"));
  assert.ok(existsSync(join(root, "package-lock.json")));
  assert.ok(existsSync(join(root, "src-tauri/Cargo.lock")));
  assert.ok(existsSync(join(root, "dist")) || existsSync(join(root, "index.html")));
});

test("runtime dependencies remain minimal and exclude dev-only tools", () => {
  const pkg = JSON.parse(read("package.json"));
  const runtime = Object.keys(pkg.dependencies || {});
  assert.ok(runtime.includes("react"));
  assert.ok(runtime.includes("react-dom"));
  assert.ok(runtime.includes("@tauri-apps/api"));
  for (const devOnly of ["vite", "@vitejs/plugin-react", "@tauri-apps/cli"]) {
    assert.ok(!runtime.includes(devOnly), `${devOnly} must stay a dev dependency`);
  }
  assert.ok(!runtime.includes("react-router-dom"));
  const cargo = read("src-tauri/Cargo.toml");
  assert.ok(!cargo.includes("reqwest"));
  assert.ok(!cargo.includes("ureq"));
  assert.match(cargo, /\[profile\.release\]\s+strip = true/);
});

test("no hardcoded development paths or online lyrics providers in application source", () => {
  const files = [
    "src/App.jsx",
    "src/App.css",
    "src/keyboardShortcuts.js",
    "src/lyricsUtils.js",
    "src-tauri/src/lib.rs",
    "src-tauri/src/commands.rs",
    "src-tauri/src/library.rs",
    "src-tauri/src/backup.rs",
    "src-tauri/src/lyrics.rs",
    "src-tauri/src/metadata.rs",
    "src-tauri/src/audio/engine.rs",
    "src-tauri/src/audio/output.rs",
    "src-tauri/src/audio/decoder.rs",
  ];
  for (const file of files) {
    const content = read(file);
    assert.ok(!content.includes("/home/ts/"), `${file} contains a development path`);
    assert.ok(!/lrclib|genius\.com|musixmatch|lyrics\.ovh|strawberry/i.test(content), `${file} references an online lyrics provider`);
  }
});

test("keyboard shortcuts remain safe in text, slider, menu, dialog, and overlay contexts", () => {
  const searchInput = target({ tagName: "INPUT" });
  assert.equal(resolveShortcutCommand(event(" ", { target: searchInput })), null);
  assert.equal(resolveShortcutCommand(event("ArrowLeft", { target: searchInput })), null);
  assert.equal(resolveShortcutCommand(event("ArrowUp", { target: searchInput })), null);
  assert.equal(resolveShortcutCommand(event("Backspace", { target: searchInput })), null);
  assert.deepEqual(
    resolveShortcutCommand(event("f", { ctrlKey: true, target: searchInput })),
    { type: "focus-search" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("q", { ctrlKey: true, target: searchInput })),
    { type: "quit" },
  );

  const slider = target({ getAttribute: () => "slider" });
  assert.equal(resolveShortcutCommand(event(" ", { target: slider })), null);
  assert.equal(resolveShortcutCommand(event("ArrowLeft", { target: slider })), null);
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowUp", { ctrlKey: true, target: slider })),
    { type: "volume-up" },
  );

  const menu = target({ closest: (selector) => (selector.includes('[role="menu"]') ? {} : null) });
  assert.equal(resolveShortcutCommand(event("ArrowDown", { target: menu })), null);
  assert.equal(resolveShortcutCommand(event("ArrowUp", { target: menu })), null);

  // Modal dialogs block all global shortcuts; their own Escape handlers run.
  for (const key of [" ", "ArrowLeft", "f", "o", "n", "q", "m"]) {
    assert.equal(
      resolveShortcutCommand(event(key, { ctrlKey: key !== " " && key !== "ArrowLeft" }), {
        blockingDialogOpen: true,
      }),
      null,
    );
  }

  // Overlays do not set blockingDialogOpen, so playback shortcuts work there.
  assert.deepEqual(resolveShortcutCommand(event(" "), { blockingDialogOpen: false }), {
    type: "toggle-play",
  });
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowRight", { ctrlKey: true })),
    { type: "seek-forward" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowDown", { ctrlKey: true })),
    { type: "volume-down" },
  );
});

test("mute toggling restores the previous audible volume and clamps safely", () => {
  const muted = toggleMuteVolume(65, 100);
  assert.deepEqual(muted, { volume: 0, restoreVolume: 65 });
  const unmuted = toggleMuteVolume(0, muted.restoreVolume);
  assert.deepEqual(unmuted, { volume: 65, restoreVolume: 65 });
  assert.deepEqual(toggleMuteVolume(0, 0), { volume: 100, restoreVolume: 100 });
  assert.deepEqual(toggleMuteVolume(0, 999), { volume: 100, restoreVolume: 100 });
  assert.deepEqual(toggleMuteVolume(250, 40), { volume: 0, restoreVolume: 100 });
  assert.equal(clampVolumeStep(0, 5), 5);
  assert.equal(clampVolumeStep(100, 5), 100);
  assert.equal(clampSeekStep(0, -5000, 10000), 0);
});

test("backup/restore hardening is present and regression-tested", () => {
  const backup = read("src-tauri/src/backup.rs");
  const library = read("src-tauri/src/library.rs");
  const commands = read("src-tauri/src/commands.rs");

  assert.match(backup, /MAX_ARTWORK_ENTRY_BYTES/);
  assert.match(backup, /MAX_DATABASE_ENTRY_BYTES/);
  assert.match(backup, /MAX_TOTAL_ENTRY_BYTES/);
  assert.match(backup, /read_manifest_from/);
  assert.match(backup, /open_backup/);
  assert.match(backup, /actual_hash != \*expected_hash/);
  assert.match(backup, /cannot create a backup while a library scan is in progress/);
  assert.match(backup, /cannot restore a backup while a library scan is in progress/);
  assert.match(backup, /pre-restore-/);
  assert.match(backup, /safety_backup_path/);
  assert.match(backup, /unique_staging_dir/);
  assert.match(backup, /fs::remove_dir_all\(&staging\)/);

  assert.match(library, /PRAGMA foreign_key_check/);
  assert.match(library, /PRAGMA wal_checkpoint\(TRUNCATE\)/);
  assert.match(library, /newer than this version supports/);
  assert.match(library, /apply_backup_restore_with_hook/);
  assert.match(library, /before-replace-database/);
  assert.match(library, /after-replace-database/);
  assert.match(library, /rollback_restore_artwork/);
  assert.match(library, /cannot restore while a library scan is in progress/);
  assert.match(library, /PRAGMA foreign_keys = ON/);

  assert.match(commands, /blocking_save_file/);
  assert.match(commands, /blocking_pick_file/);
  assert.match(commands, /output device changed, but the preference could not be saved/);

  for (const testName of [
    "backup_archive_round_trip_and_validation",
    "manifest_validation_rejects_duplicate_missing_unsafe_and_oversized_entries",
    "archive_header_and_manifest_corruption_are_rejected",
    "backup_skips_symlinks_in_managed_artwork_directory",
    "failed_backup_finalize_cleans_partial_file_and_preserves_destination",
    "restore_rejects_invalid_sqlite_archive_without_touching_live_data",
    "backup_and_restore_round_trip_preserves_database_and_artwork",
    "restore_rolls_back_artwork_and_database_on_replacement_failure",
    "scanning_blocks_snapshot_restore_and_backup",
    "newer_schema_missing_tables_and_foreign_key_violations_are_rejected",
    "restore_rejects_invalid_database_before_touching_current_data",
    "inaccessible_folder_root_is_preserved_and_reported_during_rescan",
    "library_file_status_reports_missing_files_without_modifying_records",
  ]) {
    assert.ok(backup.includes(testName) || library.includes(testName), `missing Rust regression test: ${testName}`);
  }
});

test("backup cancellation, restore confirmation, and save-failure feedback are explicit", () => {
  const commands = read("src-tauri/src/commands.rs");
  const app = read("src/App.jsx");
  const controller = read("src/hooks/usePlaybackController.js");

  assert.match(
    commands,
    /create_app_backup[\s\S]*?blocking_save_file\(\)[\s\S]*?return Ok\(None\)/,
  );
  assert.match(
    commands,
    /pick_app_backup[\s\S]*?blocking_pick_file\(\)[\s\S]*?return Ok\(None\)/,
  );
  assert.match(app, /const handleChooseRestoreBackup[\s\S]*?pick_app_backup/);
  assert.match(app, /setRestoreBackupInfo\(info\)/);
  assert.match(app, /title="Restore application backup\?"/);
  assert.match(app, /handleConfirmRestoreBackup/);
  assert.match(app, /await stopPlayback\(\)/);
  assert.match(app, /safetyBackupPath/);
  assert.match(controller, /volumeSaveFailureNotifiedRef/);
  assert.match(controller, /Could not save the volume setting\./);
});

test("lyrics and playback regression coverage remains present", () => {
  const metadata = read("src-tauri/src/metadata.rs");
  const lyrics = read("src-tauri/src/lyrics.rs");
  const engine = read("src-tauri/src/audio/engine.rs");
  const output = read("src-tauri/src/audio/output.rs");
  const decoder = read("src-tauri/src/audio/decoder.rs");
  for (const testName of [
    "extracts_wav_id3_uslt_and_sylt_lyrics_with_language",
    "parses_utf16_sylt_and_rejects_non_millisecond_timestamps",
    "raw_id3_parser_merges_sylt_frames_and_reports_unsupported_timestamp_format",
  ]) {
    assert.ok(metadata.includes(testName), `missing metadata test: ${testName}`);
  }
  for (const testName of [
    "parses_all_standard_timestamp_forms_precision_and_rejects_bad_fractions",
    "sidecar_matching_supports_remastered_artist_prefix_unicode_and_safe_rejections",
    "source_priority_follows_embedded_lrc_embedded_plain_lrc_plain_txt_plain",
    "sync_offset_applies_to_synchronized_user_and_file_lyrics",
  ]) {
    assert.ok(lyrics.includes(testName), `missing lyrics test: ${testName}`);
  }
  for (const testName of [
    "positioned_play_seeks_decoder_before_prefill",
    "shutdown_command_stops_active_playing_state_and_terminates_thread",
    "device_failure_while_playing_selects_resume_and_is_recoverable",
    "recovery_attempts_are_bounded_with_backoff",
    "seek_flush_timeout_prevents_unpause_and_late_flush_is_rejected",
  ]) {
    assert.ok(engine.includes(testName), `missing engine test: ${testName}`);
  }
  for (const testName of [
    "callback_copies_whole_frames_and_reports_underruns",
    "callback_outputs_silence_without_consuming_while_paused",
    "callback_flushes_ring_when_flush_epoch_changes_even_while_paused",
    "stream_error_classification_is_atomic_and_real_time_safe",
  ]) {
    assert.ok(output.includes(testName), `missing output callback test: ${testName}`);
  }
  for (const testName of [
    "rejects_non_audio_and_missing_files",
    "maps_corrupt_wav_to_structured_error",
    "reset_required_is_explicit_decoder_error_not_eof",
  ]) {
    assert.ok(decoder.includes(testName), `missing decoder test: ${testName}`);
  }

  const pkg = JSON.parse(read("package.json"));
  for (const testFile of [
    "tests/playbackRecovery.test.mjs",
    "tests/playbackSession.test.mjs",
    "tests/playbackStateSync.test.mjs",
    "tests/playbackUiUtils.test.mjs",
    "tests/queueUtils.test.mjs",
    "tests/queuePersistence.test.mjs",
    "tests/queueStateMachine.test.mjs",
    "tests/lyricsUtils.test.mjs",
    "tests/phase6.test.mjs",
    "tests/phase7.test.mjs",
    "tests/phase8.test.mjs",
    "tests/phase9.test.mjs",
  ]) {
    assert.ok(pkg.scripts.test.includes(testFile), `npm test must include ${testFile}`);
  }
});

test("real-time audio callback contains no locking, allocation, logging, or file I/O", () => {
  const output = read("src-tauri/src/audio/output.rs");
  const start = output.indexOf("fn process_output_with_latency<T>");
  const end = output.indexOf("pub struct OutputHandle", start);
  assert.ok(start >= 0 && end > start);
  const callbackBody = output.slice(start, end);
  for (const forbidden of [
    ".lock(",
    "Mutex",
    "vec!",
    "format!",
    "println!",
    "eprintln!",
    "File::",
    "std::fs",
    "to_string",
    "String",
  ]) {
    assert.ok(
      !callbackBody.includes(forbidden),
      `audio callback contains forbidden operation: ${forbidden}`,
    );
  }
});

test("responsive layout rules cover compact desktop sizes and scrolling", () => {
  const css = read("src/App.css");
  for (const marker of [
    "@media (max-width: 1000px)",
    "@media (max-width: 780px)",
    "@media (max-width: 860px)",
    "@media (max-height: 640px)",
    ".album-art img",
    "object-fit: cover",
    ".queue-list",
    "overflow-y: auto",
    ".settings-body",
    ".dialog-message",
  ]) {
    assert.ok(css.includes(marker), `missing responsive/layout rule: ${marker}`);
  }
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  assert.ok(config.app.windows[0].minWidth <= 800);
  assert.ok(config.app.windows[0].minHeight <= 600);
});

test("README documents release, installation, data safety, and limitations", () => {
  const readme = read("README.md");
  for (const phrase of [
    "FLAC and WAV",
    "npm run tauri dev",
    "npm run tauri build",
    "src-tauri/target/release/bundle/deb",
    "sudo dpkg -i",
    "com.ts.my-music-player",
    "Backup and restore",
    "No online lyrics",
    "not claimed to be bit-perfect",
    "AppImage",
    "NO_STRIP=true",
    "Windows and macOS",
    "Troubleshooting",
    "Manual acceptance testing",
  ]) {
    assert.ok(
      readme.toLowerCase().includes(phrase.toLowerCase()),
      `README missing required section/phrase: ${phrase}`,
    );
  }
});
