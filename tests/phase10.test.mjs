import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

test("schema remains version 4 with no unnecessary migration", () => {
  const library = read("src-tauri/src/library.rs");
  assert.match(library, /const SCHEMA_VERSION: i64 = 4;/);
  assert.match(library, /const SCHEMA_V3: i64 = 3;/);
  assert.match(library, /pub offline: bool,/);
  assert.match(library, /pub fn get_offline_tracks\(&self\)/);
  assert.match(library, /pub fn get_tracks\(&self\)/);
});

test("folder removal and scan preserve track rows instead of deleting them", () => {
  const library = read("src-tauri/src/library.rs");
  const removeStart = library.indexOf("pub fn remove_folder");
  const removeEnd = library.indexOf("/// Scan every selected folder", removeStart);
  assert.ok(removeStart >= 0 && removeEnd > removeStart);
  const removeBody = library.slice(removeStart, removeEnd);
  assert.match(removeBody, /DELETE FROM folders WHERE id = \?1/);
  assert.ok(!removeBody.includes("DELETE FROM tracks"), "remove_folder must not delete tracks");

  const replaceStart = library.indexOf("fn replace_folder_tracks");
  const replaceEnd = library.indexOf("fn load_track_cache", replaceStart);
  assert.ok(replaceStart >= 0 && replaceEnd > replaceStart);
  const replaceBody = library.slice(replaceStart, replaceEnd);
  assert.ok(!replaceBody.includes("DELETE FROM tracks"), "rescan must not delete orphaned tracks");
  assert.match(replaceBody, /ON CONFLICT\(path\) DO UPDATE SET/);
  assert.match(replaceBody, /SELECT id FROM tracks WHERE path = \?1/);
  assert.match(replaceBody, /INSERT OR IGNORE INTO folder_tracks/);
});

test("offline tracks remain available to playlists, lyrics, queue, and details", () => {
  const library = read("src-tauri/src/library.rs");
  assert.match(library, /WHERE \{membership\} \(\s*SELECT 1 FROM folder_tracks ft WHERE ft\.track_id = t\.id/);
  assert.match(library, /let membership = if offline \{ "NOT EXISTS" \} else \{ "EXISTS" \};/);

  const sourceStart = library.indexOf("pub fn get_all_track_lyrics_source_data");
  const sourceEnd = library.indexOf("pub fn check_track_available", sourceStart);
  const sourceBody = library.slice(sourceStart, sourceEnd);
  assert.match(sourceBody, /WHERE EXISTS \(\s*SELECT 1 FROM folder_tracks ft WHERE ft\.track_id = t\.id/);

  const singleStart = library.indexOf("pub fn get_track_lyrics_source_data");
  const singleEnd = library.indexOf("pub fn get_all_track_lyrics_source_data", singleStart);
  const singleBody = library.slice(singleStart, singleEnd);
  assert.match(singleBody, /WHERE t\.id = \?1/);

  const statusStart = library.indexOf("pub fn library_file_status");
  const statusEnd = library.indexOf("pub fn create_database_snapshot", statusStart);
  assert.match(library.slice(statusStart, statusEnd), /WHERE EXISTS/);
});

test("stable track identity and recovery are covered by Rust regression tests", () => {
  const library = read("src-tauri/src/library.rs");
  for (const testName of [
    "folder_removal_readdition_preserves_playlist_lyrics_queue_and_stable_ids",
    "removing_files_and_folders_preserves_playlist_queue_and_lyrics_as_offline",
    "user_lyrics_crud_offsets_persist_across_offline_and_rescan",
    "retains_artwork_for_offline_tracks_and_cleans_only_unreferenced_files",
    "backup_and_restore_round_trip_preserves_database_and_artwork",
    "inaccessible_folder_root_is_preserved_and_reported_during_rescan",
  ]) {
    assert.ok(library.includes(testName), `missing library recovery test: ${testName}`);
  }
  assert.match(library, /saved_queue/);
  assert.match(library, /get_playlist_track_ids\(playlist\.id\)\.unwrap\(\),/);
  assert.match(library, /track_rows, 2/);
  assert.match(library, /playlist_rows, 2/);
});

test("commands expose offline tracks and only invalidate cache on rescan/restore", () => {
  const commands = read("src-tauri/src/commands.rs");
  const lib = read("src-tauri/src/lib.rs");
  assert.match(commands, /pub async fn get_offline_tracks/);
  assert.match(commands, /library\.get_offline_tracks\(\)/);
  assert.ok(lib.includes("commands::get_offline_tracks"));

  const removeStart = commands.indexOf("pub async fn remove_music_folder");
  const removeEnd = commands.indexOf("pub async fn get_playlists", removeStart);
  assert.ok(removeStart >= 0 && removeEnd > removeStart);
  const removeBody = commands.slice(removeStart, removeEnd);
  assert.ok(!removeBody.includes("cache.clear"), "folder removal should preserve cached lyrics");
  assert.match(commands, /pub async fn scan_music_library[\s\S]*?cache\.clear\(\)/);
  assert.match(commands, /pub async fn restore_app_backup[\s\S]*?cache\.clear\(\)/);
});

test("frontend keeps offline tracks out of active browsing but in playlists/queue", () => {
  const app = read("src/App.jsx");
  const libraryHook = read("src/hooks/useMusicLibrary.js");

  assert.match(libraryHook, /invoke\("get_offline_tracks"\)/);
  assert.match(libraryHook, /offlineTracks/);
  assert.match(app, /const allTracks = useMemo/);
  assert.match(app, /\[\.\.\.library\.tracks, \.\.\.library\.offlineTracks\]/);
  assert.match(app, /usePlaybackController\(\{\s*libraryTracks: allTracks,/);
  assert.match(app, /usePlaylists\(\{\s*libraryTracks: allTracks,/);
  assert.match(app, /const trackById = useMemo\(\s*\(\) => new Map\(allTracks\.map/);
  assert.match(app, /indexTracks\(library\.tracks\)/);
  assert.match(app, /allTracks\.find\(\(track\) => track\.id === detailsTrackId\)/);
  assert.match(app, /playlist membership, ordering, queue entries, imported lyrics/);
  assert.match(app, /preserved as offline records/);
});

test("UI marks offline tracks and preserves playlist/lyric clarity", () => {
  const trackRow = read("src/components/TrackRow.jsx");
  const playlist = read("src/components/PlaylistDetails.jsx");
  const queue = read("src/components/QueuePanel.jsx");
  const details = read("src/components/TrackDetails.jsx");
  const playerBar = read("src/components/PlayerBar.jsx");
  const nowPlaying = read("src/components/NowPlayingView.jsx");
  const css = read("src/App.css");

  assert.match(trackRow, /track\.offline/);
  assert.match(trackRow, /track-offline-badge/);
  assert.match(playlist, /offlineCount/);
  assert.match(playlist, /playlist-offline-notice/);
  assert.match(playlist, /imported lyrics/);
  assert.match(queue, /Offline/);
  assert.match(details, /Library Status/);
  assert.match(details, /Offline — folder not currently selected/);
  assert.match(playerBar, /activeTrack\.offline/);
  assert.match(nowPlaying, /activeTrack\.offline/);
  assert.match(css, /\.track-offline-badge/);
  assert.match(css, /\.playlist-offline-notice/);
});

test("application data uses Tauri app data dir and stays lightweight", () => {
  const library = read("src-tauri/src/library.rs");
  const lib = read("src-tauri/src/lib.rs");
  assert.match(library, /app\s*\.path\(\)\s*\.app_data_dir\(\)/);
  assert.match(lib, /Library::new\(app\.handle\(\)\)/);
  assert.match(lib, /app\.manage\(library\)/);
  assert.match(lib, /app\.manage\(LyricsCache::new\(\)\)/);
  assert.match(library, /CREATE TABLE IF NOT EXISTS user_lyrics/);
  assert.match(library, /CREATE TABLE IF NOT EXISTS lyrics_sync_offsets/);
  assert.match(library, /CREATE TABLE IF NOT EXISTS player_settings/);
  assert.match(library, /INSERT INTO tracks \(\s*path, file_name, format/);
  assert.ok(!library.includes("fs::copy(&track.path"), "music files must not be copied into app data");
  const backup = read("src-tauri/src/backup.rs");
  assert.ok(!backup.includes("track.path"), "backups must not include music file paths/content");
});

test("Linux release workflow builds and uploads deb and AppImage", () => {
  const workflow = read(".github/workflows/release.yml");
  assert.match(workflow, /on:\s*\n\s*release:\s*\n\s*types: \[published\]/);
  assert.match(workflow, /permissions:\s*\n\s*contents: write/);
  assert.match(workflow, /npm run tauri build -- --bundles deb/);
  assert.match(workflow, /NO_STRIP: "true"/);
  assert.match(workflow, /npm run tauri build -- --bundles appimage/);
  assert.match(workflow, /\.deb/);
  assert.match(workflow, /\.AppImage/);
  assert.match(workflow, /dpkg-deb --info/);
  assert.match(workflow, /softprops\/action-gh-release@v2/);
  assert.match(workflow, /secrets\.GITHUB_TOKEN/);
  assert.match(workflow, /actions\/upload-artifact@v4/);
  assert.match(workflow, /src-tauri\/target\/release\/bundle\/deb/);
  assert.match(workflow, /src-tauri\/target\/release\/bundle\/appimage/);
});

test("README documents persistent data, recovery, both packages, and workflow", () => {
  const readme = read("README.md");
  for (const phrase of [
    "Offline tracks",
    "playlist",
    "lyrics",
    "lyrics_sync_offsets",
    "user_lyrics",
    "player_settings",
    "AppImage",
    "NO_STRIP=true",
    "GitHub Release",
    ".github/workflows/release.yml",
    "schema version 4",
  ]) {
    assert.ok(
      readme.toLowerCase().includes(phrase.toLowerCase()),
      `README missing Phase 10 documentation: ${phrase}`,
    );
  }
});
