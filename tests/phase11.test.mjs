import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  pruneSelectedIds,
  removeIdsFromSelection,
  selectAllTrackIds,
  toggleAllTrackSelection,
  toggleSelectedId,
} from "../src/selectionUtils.js";
import {
  normalizeScanIssue,
  normalizeScanReport,
  scanCategoryLabel,
  scanIssueDisplayPath,
  summarizeScanReport,
} from "../src/scanDiagnostics.js";
import {
  DEFAULT_APP_SETTINGS,
  DEFAULT_UI_SCALE,
  UI_SCALE_OPTIONS,
  normalizeAppSettings,
  settingCommandValue,
  updateSettingsFromKey,
} from "../src/settingsUtils.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

test("selection helpers toggle, select all, prune on search, and clear added tracks", () => {
  const tracks = [
    { id: 1, title: "One" },
    { id: 2, title: "Two" },
    { id: 3, title: "Three" },
  ];
  assert.deepEqual(toggleSelectedId([], 2), [2]);
  assert.deepEqual(toggleSelectedId([2], 2), []);
  assert.deepEqual(toggleSelectedId([1, 2], 3), [1, 2, 3]);
  assert.deepEqual(toggleSelectedId([1], null), [1]);

  assert.deepEqual(selectAllTrackIds(tracks), [1, 2, 3]);
  assert.deepEqual(selectAllTrackIds([{ id: 1 }, { id: 1 }, { id: 2 }]), [1, 2]);

  // Filtering/searching hides tracks; hidden IDs are pruned from selection.
  assert.deepEqual(pruneSelectedIds([1, 2, 3], [tracks[0], tracks[2]]), [1, 3]);
  assert.deepEqual(pruneSelectedIds([1, 3], [tracks[0], tracks[2]]), [1, 3]);
  assert.deepEqual(pruneSelectedIds([1, 2], []), []);

  assert.deepEqual(toggleAllTrackSelection([], tracks), [1, 2, 3]);
  assert.deepEqual(toggleAllTrackSelection([1], tracks), [1, 2, 3]);
  assert.deepEqual(toggleAllTrackSelection([1, 2, 3], tracks), []);
  assert.deepEqual(
    toggleAllTrackSelection([1, 2, 3, 9], [tracks[0], tracks[1]]),
    [3, 9],
  );
  assert.deepEqual(removeIdsFromSelection([1, 2, 3], [2, 3]), [1]);
  assert.deepEqual(removeIdsFromSelection([1], [2]), [1]);
});

test("scan diagnostics normalize categories and compare active vs supported counts", () => {
  const report = normalizeScanReport({
    foldersScanned: 1,
    filesSeen: 773,
    tracksIndexed: 743,
    skippedCount: 30,
    totalAudioFiles: 770,
    supportedAudioFiles: 743,
    newTracks: 0,
    existingTracks: 743,
    unsupportedAudioFiles: 27,
    otherExcludedFiles: 3,
    accessErrors: 0,
    decodingErrors: 0,
    metadataFallbackTracks: 0,
    databaseErrors: 0,
    activeTracks: 743,
    offlineTracks: 0,
    skippedFiles: [
      {
        path: "/home/user/music/track.m4a",
        relativePath: "track.m4a",
        category: "unsupported-audio",
        reason: "unsupported audio format (.m4a)",
      },
    ],
    metadataIssues: [],
  });
  const summary = summarizeScanReport(report);
  assert.equal(summary.totalAudioFiles, 770);
  assert.equal(summary.supportedAudioFiles, 743);
  assert.equal(summary.activeTracks, 743);
  assert.equal(summary.unsupportedAudioFiles, 27);
  assert.equal(summary.otherExcludedFiles, 3);
  assert.equal(summary.difference, 0);
  assert.equal(summary.activeMatchesSupported, true);
  assert.equal(summary.breakdown.length, 10);
  assert.equal(summary.breakdown.find((item) => item.key === "unsupported").value, 27);
  assert.equal(scanCategoryLabel("unsupported-audio"), "Unsupported audio");
  assert.equal(scanCategoryLabel("unknown"), "Other");
  assert.equal(
    scanIssueDisplayPath(report.skippedFiles[0]),
    "track.m4a",
  );
  assert.equal(
    scanIssueDisplayPath({ path: "/home/user/music/a/broken.flac", relativePath: "" }),
    "broken.flac",
  );
  assert.equal(scanIssueDisplayPath(null), "Unknown file");

  const withDecodeError = summarizeScanReport({
    ...report,
    supportedAudioFiles: 3,
    activeTracks: 2,
    decodingErrors: 1,
  });
  assert.equal(withDecodeError.difference, -1);
  assert.equal(withDecodeError.activeMatchesSupported, false);
  assert.match(withDecodeError.differenceExplanation, /1 decode error/);

  const withDuplicateDedup = summarizeScanReport({
    ...report,
    supportedAudioFiles: 5,
    activeTracks: 4,
    decodingErrors: 0,
  });
  assert.match(withDuplicateDedup.differenceExplanation, /overlapping folders/);

  const fallback = summarizeScanReport({
    ...report,
    metadataFallbackTracks: 1,
    metadataIssues: [
      normalizeScanIssue({
        path: "/home/user/music/fallback.wav",
        relativePath: "fallback.wav",
        category: "metadata-fallback",
        reason: "metadata parsing failed",
      }),
    ],
  });
  assert.equal(fallback.metadataFallbackTracks, 1);
  assert.equal(fallback.metadataIssues[0].relativePath, "fallback.wav");
  assert.equal(normalizeScanReport(null), null);
  assert.deepEqual(normalizeScanReport({}), {
    foldersScanned: 0,
    filesSeen: 0,
    tracksIndexed: 0,
    skippedCount: 0,
    totalAudioFiles: 0,
    supportedAudioFiles: 0,
    newTracks: 0,
    existingTracks: 0,
    unsupportedAudioFiles: 0,
    otherExcludedFiles: 0,
    accessErrors: 0,
    decodingErrors: 0,
    metadataFallbackTracks: 0,
    databaseErrors: 0,
    activeTracks: 0,
    offlineTracks: 0,
    skippedFiles: [],
    metadataIssues: [],
  });
});

test("UI scale settings validate allowed percentages, persist, and reset", () => {
  assert.equal(DEFAULT_UI_SCALE, 100);
  assert.equal(DEFAULT_APP_SETTINGS.uiScale, 100);
  assert.deepEqual(UI_SCALE_OPTIONS, [85, 90, 95, 100, 105, 110, 115, 120, 125]);
  assert.equal(normalizeAppSettings(null).uiScale, 100);
  assert.equal(normalizeAppSettings({ uiScale: 85 }).uiScale, 85);
  assert.equal(normalizeAppSettings({ uiScale: 125 }).uiScale, 125);
  assert.equal(normalizeAppSettings({ uiScale: 80 }).uiScale, 100);
  assert.equal(normalizeAppSettings({ uiScale: 101 }).uiScale, 100);
  assert.equal(normalizeAppSettings({ uiScale: "bad" }).uiScale, 100);
  assert.equal(settingCommandValue("ui_scale", 120), "120");
  const saved = updateSettingsFromKey(DEFAULT_APP_SETTINGS, "ui_scale", 115);
  assert.equal(saved.uiScale, 115);
  const rejected = updateSettingsFromKey(saved, "ui_scale", 999);
  assert.equal(rejected.uiScale, 115);
  const reset = updateSettingsFromKey(saved, "ui_scale", 100);
  assert.equal(reset.uiScale, 100);
});

test("Rust scan diagnostics and bulk playlist APIs cover identified gaps", () => {
  const library = read("src-tauri/src/library.rs");
  const commands = read("src-tauri/src/commands.rs");
  const lib = read("src-tauri/src/lib.rs");

  assert.match(library, /pub total_audio_files: u64/);
  assert.match(library, /pub supported_audio_files: u64/);
  assert.match(library, /pub new_tracks: u64/);
  assert.match(library, /pub existing_tracks: u64/);
  assert.match(library, /pub unsupported_audio_files: u64/);
  assert.match(library, /pub other_excluded_files: u64/);
  assert.match(library, /pub access_errors: u64/);
  assert.match(library, /pub decoding_errors: u64/);
  assert.match(library, /pub metadata_fallback_tracks: u64/);
  assert.match(library, /pub database_errors: u64/);
  assert.match(library, /pub metadata_issues: Vec<ScanIssue>/);
  assert.match(library, /pub active_tracks: u64/);
  assert.match(library, /pub relative_path: String/);
  assert.match(library, /pub category: String/);
  assert.match(library, /fn is_audio_extension/);
  assert.match(library, /supported formats are FLAC and WAV/);
  assert.match(library, /imported with filename fallback/);
  assert.match(library, /progress_database_failure/);
  assert.match(library, /cannot create a consistent backup while a library scan is in progress/);
  assert.ok(!library.includes("DELETE FROM tracks"), "no automatic track deletion should reappear");
  assert.match(library, /const SCHEMA_VERSION: i64 = 4;/);

  assert.match(library, /pub fn add_tracks_to_playlists/);
  assert.match(library, /pub fn add_track_to_playlist/);
  assert.match(library, /skipped_existing/);
  assert.match(library, /COALESCE\(MAX\(position\), -1\) \+ 1/);

  assert.match(library, /pub ui_scale: u32/);
  assert.match(library, /const UI_SCALE_PERCENTS: &\[u32\] = &\[85, 90, 95, 100, 105, 110, 115, 120, 125\]/);
  assert.match(library, /"ui_scale"/);

  assert.match(commands, /pub async fn add_tracks_to_playlists/);
  assert.match(commands, /pub fn apply_ui_scale/);
  assert.match(commands, /set_zoom\(scale\)/);
  assert.ok(lib.includes("commands::add_tracks_to_playlists"));
  assert.ok(lib.includes("commands::apply_ui_scale"));

  for (const testName of [
    "scan_report_diagnoses_unsupported_audio_and_supported_file_coverage",
    "metadata_parse_failure_is_imported_with_fallback_and_reported",
    "database_failure_diagnostics_are_recorded_per_file",
    "bulk_playlist_addition_appends_without_duplicates_and_preserves_order",
    "folder_removal_readdition_preserves_playlist_lyrics_queue_and_stable_ids",
    "removing_files_and_folders_preserves_playlist_queue_and_lyrics_as_offline",
    "user_lyrics_crud_offsets_persist_across_offline_and_rescan",
  ]) {
    assert.ok(library.includes(testName), `missing Rust regression test: ${testName}`);
  }
});

test("frontend wires multi-selection, bulk playlists, sticky controls, and UI scaling", () => {
  const app = read("src/App.jsx");
  const trackList = read("src/components/TrackList.jsx");
  const trackRow = read("src/components/TrackRow.jsx");
  const selectionBar = read("src/components/TrackSelectionBar.jsx");
  const picker = read("src/components/PlaylistPickerDialog.jsx");
  const controls = read("src/components/LibraryControls.jsx");
  const settingsPanel = read("src/components/SettingsPanel.jsx");
  const toolbar = read("src/components/LibraryToolbar.jsx");
  const libraryHook = read("src/hooks/useMusicLibrary.js");
  const playlistsHook = read("src/hooks/usePlaylists.js");
  const css = read("src/App.css");

  assert.match(app, /selectedTrackIds/);
  assert.match(app, /const selectableTracks = useMemo/);
  assert.match(app, /pruneSelectedIds/);
  assert.match(app, /selectionBar=\{selectionBar\}/);
  assert.match(app, /TrackSelectionBar/);
  assert.match(app, /with-library-controls/);
  assert.match(app, /handlePickerAddToPlaylists/);
  assert.match(app, /onAddToPlaylists=\{handlePickerAddToPlaylists\}/);
  assert.match(app, /addTracksToPlaylists/);
  assert.match(app, /apply_ui_scale/);
  assert.match(app, /appSettings\.uiScale/);
  assert.match(app, /\{\.\.\.trackSelectionProps\}/);

  assert.match(selectionBar, /Select all/);
  assert.match(selectionBar, /Clear selection/);
  assert.match(selectionBar, /Add to Playlist/);
  assert.match(selectionBar, /selected/);
  assert.match(trackList, /track-select-header/);
  assert.match(trackList, /indeterminate/);
  assert.match(trackList, /onToggleSelectAll/);
  assert.match(trackRow, /track-select-checkbox/);
  assert.match(trackRow, /event\.stopPropagation\(\)/);
  assert.match(trackRow, /onToggleSelect/);

  assert.match(picker, /playlist-picker-checkbox/);
  assert.match(picker, /selectAllPlaylists/);
  assert.match(picker, /clearPlaylistSelection/);
  assert.match(picker, /handleSave/);
  assert.match(picker, /selected tracks/);
  assert.match(picker, /Create &amp; Add/);

  assert.match(controls, /selectionBar = null/);
  assert.match(controls, /ResizeObserver/);
  assert.match(controls, /--library-controls-sticky-height/);
  assert.match(settingsPanel, /settings-ui-scale/);
  assert.match(settingsPanel, /UI_SCALE_OPTIONS/);
  assert.match(settingsPanel, /Reset to 100%/);
  assert.match(settingsPanel, /Interface scale/);

  assert.match(toolbar, /summarizeScanReport/);
  assert.match(toolbar, /Total audio files discovered/);
  assert.match(toolbar, /Unsupported audio files/);
  assert.match(toolbar, /Active library tracks/);
  assert.match(toolbar, /scanIssueDisplayPath/);
  assert.match(libraryHook, /normalizeScanReport/);
  assert.match(playlistsHook, /add_tracks_to_playlists/);
  assert.match(playlistsHook, /addTracksToPlaylists/);

  assert.match(css, /\.library-controls\s*\{[\s\S]*?position: sticky/);
  assert.match(css, /--control-height: 28px/);
  assert.match(css, /main-scroll\.with-library-controls \.track-list-header/);
  assert.match(css, /\.track-selection-bar/);
  assert.match(css, /\.track-row\.track-row-selectable/);
  assert.match(css, /\.track-row\.track-row-selectable\s*\{[\s\S]*?28px/);
  assert.match(css, /\.playlist-picker-option/);
  assert.match(css, /\.scan-diagnostics-grid/);
  assert.match(css, /\.settings-scale-row/);
});

test("scan diagnostics UI uses relative paths and preserves existing docs", () => {
  const toolbar = read("src/components/LibraryToolbar.jsx");
  assert.ok(!toolbar.includes("{issue.path}"), "normal UI must not expose absolute paths");
  assert.match(toolbar, /issue\.relativePath/);
  const readme = read("README.md");
  for (const phrase of [
    "Multi-select and multi-playlist assignment",
    "Library scan diagnostics",
    "Interface scaling",
    "Unsupported audio files",
    "mp3",
    "m4a",
    "sticky",
    "85%–125%",
    "player_settings",
    "folder-relative paths",
  ]) {
    assert.ok(
      readme.toLowerCase().includes(phrase.toLowerCase()),
      `README missing Phase 11 documentation: ${phrase}`,
    );
  }
});
