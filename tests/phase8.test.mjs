import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  KEYBOARD_SHORTCUT_GROUPS,
  SEEK_STEP_MS,
  VOLUME_STEP,
  clampSeekStep,
  clampVolumeStep,
  classifyShortcutTarget,
  resolveShortcutCommand,
} from "../src/keyboardShortcuts.js";
import {
  buildAlbums,
  buildArtists,
  indexTracks,
} from "../src/libraryUtils.js";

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

test("shortcut resolver handles playback, navigation, and app commands", () => {
  assert.deepEqual(resolveShortcutCommand(event(" ")), { type: "toggle-play" });
  assert.deepEqual(resolveShortcutCommand(event("ArrowLeft")), {
    type: "previous-track",
  });
  assert.deepEqual(resolveShortcutCommand(event("ArrowRight")), {
    type: "next-track",
  });
  assert.deepEqual(resolveShortcutCommand(event("ArrowUp")), {
    type: "navigate-up",
  });
  assert.deepEqual(resolveShortcutCommand(event("ArrowDown")), {
    type: "navigate-down",
  });
  assert.deepEqual(resolveShortcutCommand(event("f", { ctrlKey: true })), {
    type: "focus-search",
  });
  assert.deepEqual(resolveShortcutCommand(event("o", { ctrlKey: true })), {
    type: "add-folder",
  });
  assert.deepEqual(resolveShortcutCommand(event("n", { ctrlKey: true })), {
    type: "new-playlist",
  });
  assert.deepEqual(resolveShortcutCommand(event("q", { ctrlKey: true })), {
    type: "quit",
  });
  assert.deepEqual(resolveShortcutCommand(event("m", { ctrlKey: true })), {
    type: "toggle-mute",
  });
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowLeft", { ctrlKey: true })),
    { type: "seek-backward" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowRight", { metaKey: true })),
    { type: "seek-forward" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowUp", { ctrlKey: true })),
    { type: "volume-up" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowDown", { ctrlKey: true })),
    { type: "volume-down" },
  );
});

test("shortcuts avoid text editing, sliders, menus, and blocking dialogs", () => {
  const input = target({ tagName: "INPUT" });
  assert.equal(resolveShortcutCommand(event(" ", { target: input })), null);
  assert.equal(
    resolveShortcutCommand(event("ArrowLeft", { target: input })),
    null,
  );
  assert.equal(
    resolveShortcutCommand(event("ArrowLeft", { ctrlKey: true, target: input })),
    null,
  );
  assert.deepEqual(
    resolveShortcutCommand(event("f", { ctrlKey: true, target: input })),
    { type: "focus-search" },
  );

  const button = target({ tagName: "BUTTON" });
  assert.equal(resolveShortcutCommand(event(" ", { target: button })), null);

  const dropdown = target({
    closest: (selector) => (selector.includes(".dropdown") ? {} : null),
  });
  assert.equal(
    resolveShortcutCommand(event("ArrowDown", { target: dropdown })),
    null,
  );
  assert.deepEqual(resolveShortcutCommand(event(" ", { target: dropdown })), {
    type: "toggle-play",
  });

  assert.equal(
    resolveShortcutCommand(event(" "), { blockingDialogOpen: true }),
    null,
  );
  assert.equal(resolveShortcutCommand(event("x")), null);
  assert.equal(
    resolveShortcutCommand(event("f", { altKey: true, ctrlKey: true })),
    null,
  );
  assert.equal(classifyShortcutTarget(null).spaceBlocked, false);
});

test("volume and seek steps clamp safely at boundaries", () => {
  assert.equal(VOLUME_STEP, 5);
  assert.equal(SEEK_STEP_MS, 5000);
  assert.equal(clampVolumeStep(98, 5), 100);
  assert.equal(clampVolumeStep(2, -5), 0);
  assert.equal(clampVolumeStep(40, 5), 45);
  assert.equal(clampSeekStep(1000, -5000, 120000), 0);
  assert.equal(clampSeekStep(118000, 5000, 120000), 120000);
  assert.equal(clampSeekStep(5000, 5000, null), 10000);
});

test("shortcut metadata exposes all required desktop controls", () => {
  const all = KEYBOARD_SHORTCUT_GROUPS.flatMap((group) =>
    group.items.map((item) => `${item.keys} ${item.action}`),
  ).join("\n");
  for (const expected of [
    "Space",
    "Ctrl+F",
    "Ctrl+O",
    "Ctrl+N",
    "Ctrl+Q",
    "Ctrl+M",
    "Ctrl+←",
    "Ctrl+↑",
    "Esc",
    "Seek",
    "Mute",
  ]) {
    assert.ok(all.includes(expected), `missing shortcut metadata: ${expected}`);
  }
});

test("album and artist grouping normalizes casing/whitespace without merging unrelated artists", () => {
  const tracks = [
    { id: 1, path: "/a.flac", title: "One", artist: "  The  Artist ", album: "Record", albumArtist: "The Artist", trackNumber: 1 },
    { id: 2, path: "/b.flac", title: "Two", artist: "the artist", album: "record", albumArtist: "the artist", trackNumber: 2 },
    { id: 3, path: "/c.flac", title: "Other", artist: "Different Artist", album: "Record", albumArtist: "Different Artist" },
    { id: 4, path: "/d.wav", title: "Solo", artist: "", album: "", albumArtist: "" },
  ];
  const indexed = indexTracks(tracks);
  const albums = buildAlbums(indexed);
  const recordGroups = albums.filter((album) => album.title.toLowerCase() === "record");
  assert.equal(recordGroups.length, 2);
  assert.equal(
    recordGroups.find((album) => album.artist.toLowerCase() === "the artist")
      .trackCount,
    2,
  );
  const artists = buildArtists(indexed, albums);
  assert.equal(artists.filter((artist) => artist.name.toLowerCase() === "the artist").length, 1);
  assert.equal(artists.filter((artist) => artist.name === "Unknown Artist").length, 1);
  assert.equal(artists.find((artist) => artist.name === "Unknown Artist").isUnknown, true);
});

test("large library indexing/filtering remains deterministic", () => {
  const tracks = Array.from({ length: 3000 }, (_, index) => ({
    id: index + 1,
    path: `/music/track-${index}.flac`,
    title: `Track ${index}`,
    artist: `Artist ${index % 60}`,
    album: `Album ${index % 120}`,
    albumArtist: `Artist ${index % 60}`,
    trackNumber: (index % 12) + 1,
    durationMs: 180000 + index,
  }));
  const indexed = indexTracks(tracks);
  assert.equal(indexed.length, 3000);
  const albums = buildAlbums(indexed);
  const artists = buildArtists(indexed, albums);
  assert.equal(albums.length, 120);
  assert.equal(artists.length, 60);
  assert.equal(albums.reduce((sum, album) => sum + album.trackCount, 0), 3000);
});

test("backup implementation is versioned, validated, and creates a safety backup", () => {
  const backup = read("src-tauri/src/backup.rs");
  assert.match(backup, /BACKUP_MAGIC/);
  assert.match(backup, /BACKUP_FORMAT_VERSION/);
  assert.match(backup, /"my-music-player-backup"/);
  assert.match(backup, /validate_manifest/);
  assert.match(backup, /sha256/);
  assert.match(backup, /partial-/);
  assert.match(backup, /pre-restore-/);
  assert.match(backup, /Library::validate_restorable_database/);
  assert.match(backup, /apply_backup_restore/);
  const library = read("src-tauri/src/library.rs");
  assert.match(library, /validate_restorable_database/);
  assert.match(library, /PRAGMA integrity_check/);
  assert.match(library, /PRAGMA user_version/);
  assert.match(library, /library_file_status/);
  assert.match(library, /apply_backup_restore/);
  assert.match(library, /existing entries preserved/);
  const commands = read("src-tauri/src/commands.rs");
  assert.match(commands, /create_app_backup/);
  assert.match(commands, /pick_app_backup/);
  assert.match(commands, /restore_app_backup/);
  assert.match(commands, /get_library_file_status/);
  assert.match(commands, /quit_application/);
  assert.match(commands, /blocking_save_file/);
  assert.match(commands, /blocking_pick_file/);
  const lib = read("src-tauri/src/lib.rs");
  assert.match(lib, /mod backup;/);
  for (const command of [
    "create_app_backup",
    "pick_app_backup",
    "restore_app_backup",
    "get_library_file_status",
    "quit_application",
  ]) {
    assert.ok(lib.includes(`commands::${command}`), `missing command registration: ${command}`);
  }
});

test("frontend exposes Phase 8 desktop workflows without replacing existing systems", () => {
  const app = read("src/App.jsx");
  assert.match(app, /resolveShortcutCommand/);
  assert.match(app, /handleAddAlbumToQueue/);
  assert.match(app, /handleAddArtistToQueue/);
  assert.match(app, /handleRequestClearQueue/);
  assert.match(app, /handleRequestRemoveFolder/);
  assert.match(app, /handleCreateBackup/);
  assert.match(app, /handleChooseRestoreBackup/);
  assert.match(app, /handleConfirmRestoreBackup/);
  assert.match(app, /restoreComplete/);
  assert.match(app, /fileAvailable=/);

  const settings = read("src/components/SettingsPanel.jsx");
  assert.match(settings, /Backup & Data/);
  assert.match(settings, /Shortcuts/);
  assert.match(settings, /KEYBOARD_SHORTCUT_GROUPS/);
  assert.match(settings, /Check music files/);
  assert.match(settings, /get_library_file_status/);
  assert.match(settings, /Create backup/);
  assert.match(settings, /Choose backup to restore/);

  const album = read("src/components/AlbumDetails.jsx");
  const artist = read("src/components/ArtistDetails.jsx");
  assert.match(album, /Play album/);
  assert.match(album, /Add album to queue/);
  assert.match(artist, /Play artist/);
  assert.match(artist, /Add artist to queue/);

  const player = read("src/components/PlayerBar.jsx");
  const nowPlaying = read("src/components/NowPlayingView.jsx");
  assert.match(player, /shortcut="Space"/);
  assert.match(player, /shortcut="Ctrl\+←"/);
  assert.match(player, /shortcut="Ctrl\+→"/);
  assert.match(player, /onToggleMute/);
  assert.match(nowPlaying, /onToggleMute/);
  assert.match(nowPlaying, /shortcut="Space"/);

  const trackRow = read("src/components/TrackRow.jsx");
  assert.match(trackRow, /data-track-id/);
  const details = read("src/components/TrackDetails.jsx");
  assert.match(details, /File Availability/);
  assert.match(details, /Missing or unreadable/);

  const confirm = read("src/components/ConfirmDialog.jsx");
  assert.match(confirm, /hideCancel/);
});

test("Tauri release metadata keeps the existing app identifier and local asset paths", () => {
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  assert.equal(config.productName, "My Music Player");
  assert.equal(config.version, "0.1.0");
  assert.equal(config.identifier, "com.ts.my-music-player");
  assert.equal(config.build.frontendDist, "../dist");
  assert.equal(config.build.devUrl, "http://localhost:1420");
  assert.ok(config.app.windows[0].title);
  assert.ok(config.app.windows[0].minWidth >= 640);
  assert.ok(config.bundle.active);
  assert.ok(config.bundle.targets.includes("deb"));
  assert.ok(config.bundle.icon.includes("icons/icon.png"));
  assert.ok(config.bundle.category);
  assert.ok(config.bundle.shortDescription);
  const readme = read("README.md");
  assert.match(readme, /npm run tauri build/);
  assert.match(readme, /npm run tauri dev/);
  assert.match(readme, /mmpbackup/);
  assert.match(readme, /does not install/);
  assert.match(readme, /AppImage/);
});
