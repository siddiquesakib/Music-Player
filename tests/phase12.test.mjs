import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  KEYBOARD_SHORTCUT_GROUPS,
  SEEK_STEP_MS,
  clampSeekStep,
  classifyShortcutTarget,
  resolveShortcutCommand,
} from "../src/keyboardShortcuts.js";
import {
  UNKNOWN_ARTIST_KEY,
  albumIdForTrack,
  artistKeyForTrack,
  buildAlbums,
  buildArtists,
  indexTracks,
} from "../src/libraryUtils.js";
import {
  nextFocusedTrackId,
  pruneSelectedIds,
  selectAllTrackIds,
  toggleAllTrackSelection,
  toggleSelectedId,
} from "../src/selectionUtils.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

function target(overrides = {}) {
  return {
    tagName: "DIV",
    isContentEditable: false,
    classList: { contains: () => false },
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

test("focused track navigation stays inside the visible list and never wraps past boundaries", () => {
  const tracks = [
    { id: 1, title: "One" },
    { id: 2, title: "Two" },
    { id: 3, title: "Three" },
  ];
  assert.equal(nextFocusedTrackId(tracks, null, 1), 1);
  assert.equal(nextFocusedTrackId(tracks, null, -1), 3);
  assert.equal(nextFocusedTrackId(tracks, 2, 1), 3);
  assert.equal(nextFocusedTrackId(tracks, 2, -1), 1);
  assert.equal(nextFocusedTrackId(tracks, 1, -1), 1);
  assert.equal(nextFocusedTrackId(tracks, 3, 1), 3);
  assert.equal(nextFocusedTrackId([], null, 1), null);
  assert.equal(nextFocusedTrackId([tracks[0], tracks[2]], 1, 1), 3);
});

test("shortcut resolver implements the refined playback and focus shortcuts", () => {
  assert.deepEqual(resolveShortcutCommand(event("ArrowLeft")), {
    type: "previous-track",
  });
  assert.deepEqual(resolveShortcutCommand(event("ArrowRight")), {
    type: "next-track",
  });
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowLeft", { ctrlKey: true })),
    { type: "seek-backward" },
  );
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowRight", { ctrlKey: true })),
    { type: "seek-forward" },
  );
  assert.deepEqual(resolveShortcutCommand(event("ArrowUp")), {
    type: "navigate-up",
  });
  assert.deepEqual(resolveShortcutCommand(event("ArrowDown")), {
    type: "navigate-down",
  });
  assert.deepEqual(resolveShortcutCommand(event("Enter")), {
    type: "play-focused",
  });
  assert.deepEqual(resolveShortcutCommand(event(" ")), { type: "toggle-play" });
  assert.equal(SEEK_STEP_MS, 5000);
  assert.equal(clampSeekStep(12000, -SEEK_STEP_MS, 60000), 7000);
  assert.equal(clampSeekStep(12000, SEEK_STEP_MS, 60000), 17000);
  assert.equal(clampSeekStep(2000, -SEEK_STEP_MS, 60000), 0);
  assert.equal(clampSeekStep(58000, SEEK_STEP_MS, 60000), 60000);
});

test("shortcuts do not steal text editing, dialogs, links, or buttons, but Enter works on a focused row", () => {
  const input = target({ tagName: "INPUT" });
  for (const key of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Enter", " "]) {
    assert.equal(resolveShortcutCommand(event(key, { target: input })), null);
  }
  assert.equal(
    resolveShortcutCommand(event("ArrowLeft", { ctrlKey: true, target: input })),
    null,
  );
  assert.deepEqual(
    resolveShortcutCommand(event("f", { ctrlKey: true, target: input })),
    { type: "focus-search" },
  );

  const textarea = target({ tagName: "TEXTAREA" });
  assert.equal(resolveShortcutCommand(event("ArrowRight", { target: textarea })), null);
  assert.equal(resolveShortcutCommand(event("Enter", { target: textarea })), null);

  const editable = target({ isContentEditable: true });
  assert.equal(resolveShortcutCommand(event("ArrowDown", { target: editable })), null);
  assert.equal(resolveShortcutCommand(event("Enter", { target: editable })), null);

  const button = target({ tagName: "BUTTON" });
  assert.equal(resolveShortcutCommand(event("Enter", { target: button })), null);
  assert.equal(resolveShortcutCommand(event(" ", { target: button })), null);

  const rowLink = target({
    tagName: "BUTTON",
    closest: (selector) =>
      selector.includes(".track-row-main") ? {} : null,
  });
  assert.equal(resolveShortcutCommand(event("Enter", { target: rowLink })), null);

  const rowSurface = target({
    tagName: "DIV",
    classList: { contains: (name) => name === "track-row-main" },
  });
  assert.deepEqual(resolveShortcutCommand(event("Enter", { target: rowSurface })), {
    type: "play-focused",
  });
  assert.deepEqual(
    resolveShortcutCommand(event("ArrowDown", { target: rowSurface })),
    { type: "navigate-down" },
  );

  const menu = target({
    closest: (selector) => (selector.includes('[role="menu"]') ? {} : null),
  });
  assert.equal(resolveShortcutCommand(event("ArrowDown", { target: menu })), null);

  assert.equal(
    resolveShortcutCommand(event("Enter"), { blockingDialogOpen: true }),
    null,
  );
  assert.equal(
    resolveShortcutCommand(event("ArrowLeft"), { blockingDialogOpen: true }),
    null,
  );
  assert.equal(classifyShortcutTarget(rowSurface).trackRowSurface, true);
});

test("track rows focus on single click, play only on double click, and keep checkbox selection separate", () => {
  const trackRow = read("src/components/TrackRow.jsx");
  const trackList = read("src/components/TrackList.jsx");
  const app = read("src/App.jsx");

  assert.match(trackRow, /className=\{`track-row-main/);
  assert.match(trackRow, /tabIndex=\{0\}/);
  assert.match(trackRow, /onClick=\{\(event\) => \{[\s\S]*?onSelect\?\.\(track\);/);
  assert.match(
    trackRow,
    /onDoubleClick=\{\(event\) => \{[\s\S]*?event\.preventDefault\(\);[\s\S]*?onPlay\?\.\(track\);/,
  );
  assert.doesNotMatch(
    trackRow.slice(
      trackRow.indexOf("onClick={(event) => {"),
      trackRow.indexOf("onDoubleClick="),
    ),
    /onPlay\?\.\(track\)|playContext|playNow/,
  );
  assert.match(trackRow, /type="checkbox"[\s\S]*?onChange=\{\(\) => onToggleSelect\?\.\(track\)\}/);
  const checkboxBlock = trackRow.slice(
    trackRow.indexOf('type="checkbox"'),
    trackRow.indexOf("aria-label={isChecked"),
  );
  assert.doesNotMatch(checkboxBlock, /stopPropagation/);
  assert.match(trackRow, /isSelected \? "selected" : ""/);
  assert.match(trackRow, /isChecked \? "track-row-checked" : ""/);
  assert.equal((trackRow.match(/onPlay\?\.\(track\)/g) || []).length, 1);

  assert.match(trackList, /onPlayTrack = null/);
  assert.match(trackList, /onPlay=\{onPlayTrack\}/);
  assert.match(trackList, /indeterminate = Boolean\(someSelected && !allSelected\)/);
  assert.match(trackList, /onToggleSelectAll/);

  assert.match(app, /const handleFocusTrack = useCallback\(\(track\) => \{[\s\S]*?setSelectedTrackId\(track\.id\);/);
  const focusHandler = app.slice(
    app.indexOf("const handleFocusTrack"),
    app.indexOf("const handlePlaySongTrack"),
  );
  assert.doesNotMatch(focusHandler, /playContext|playNow|playNext\(/);

  assert.match(app, /const handlePlaySongTrack = useCallback\([\s\S]*?playContext\(sortedTracks, track\.id \?\? null\)/);
  assert.match(app, /const handlePlayAlbumTrack = useCallback\([\s\S]*?playContext\(selectedAlbum\.tracks, track\.id \?\? null\)/);
  assert.match(app, /const handlePlayArtistTrack = useCallback\([\s\S]*?playContext\(selectedArtist\.tracks, track\.id \?\? null\)/);
  assert.match(app, /const handlePlayPlaylistTrack = useCallback\([\s\S]*?playContext\(playlistTracks, track\.id \?\? null\)/);

  assert.match(app, /const handlePlayFocusedTrack = useCallback\([\s\S]*?keyboardTrackList/);
  assert.match(app, /case "play-focused":/);
  assert.match(app, /case "navigate-up":[\s\S]*?nextFocusedTrackId/);
  assert.match(app, /querySelector\("\.track-row-main"\)/);
  assert.match(app, /case "previous-track":[\s\S]*?ctx\.playPreviousTrack\(\)/);
  assert.match(app, /case "next-track":[\s\S]*?ctx\.playNextTrack\(\)/);
  assert.match(app, /case "seek-backward":[\s\S]*?SEEK_STEP_MS/);

  assert.match(app, /onSelect=\{handleFocusTrack\}/);
  assert.match(app, /onPlayTrack=\{handlePlaySongTrack\}/);
  assert.match(app, /onToggleSelect=\{handleToggleTrackSelection\}/);
  assert.match(app, /onSelectTrack=\{handleFocusTrack\}/);
  assert.match(app, /selectedTrackIdSet/);
  assert.match(app, /pruneSelectedIds\(previous, selectableTracks\)/);
  assert.match(app, /toggleAllTrackSelection/);
  assert.match(app, /handleAddSelectedToPlaylist/);
});

test("album and artist links resolve to the clicked group and preserve track-row isolation", () => {
  const tracks = [
    {
      id: 1,
      path: "/music/a.flac",
      title: "First",
      artist: "The Artist",
      albumArtist: "The Artist",
      album: "Record One",
      trackNumber: 1,
    },
    {
      id: 2,
      path: "/music/b.flac",
      title: "Second",
      artist: "The Artist",
      albumArtist: "The Artist",
      album: "Record One",
      trackNumber: 2,
    },
    {
      id: 3,
      path: "/music/c.wav",
      title: "Other",
      artist: "Another Artist",
      albumArtist: "Another Artist",
      album: "Record Two",
    },
    {
      id: 4,
      path: "/music/d.wav",
      title: "No Metadata",
      artist: "",
      albumArtist: "",
      album: "",
    },
  ];
  const indexed = indexTracks(tracks);
  const albums = buildAlbums(indexed);
  const artists = buildArtists(indexed, albums);
  const albumById = new Map(albums.map((album) => [album.id, album]));
  const artistByKey = new Map(artists.map((artist) => [artist.key, artist]));

  for (const track of tracks.slice(0, 3)) {
    const album = albumById.get(albumIdForTrack(track));
    assert.ok(album, `missing album for track ${track.id}`);
    assert.ok(album.tracks.some((candidate) => candidate.id === track.id));
    const artist = artistByKey.get(artistKeyForTrack(track));
    assert.ok(artist, `missing artist for track ${track.id}`);
    assert.ok(artist.tracks.some((candidate) => candidate.id === track.id));
  }
  assert.equal(albumIdForTrack(tracks[3]), null);
  assert.equal(artistKeyForTrack(tracks[3]), UNKNOWN_ARTIST_KEY);
  assert.notEqual(albumIdForTrack(tracks[0]), albumIdForTrack(tracks[2]));

  const trackRow = read("src/components/TrackRow.jsx");
  assert.match(trackRow, /onOpenArtist\(track\)/);
  assert.match(trackRow, /onOpenAlbum\(track\)/);
  assert.match(trackRow, /event\.stopPropagation\(\)/);
  assert.match(trackRow, /onDoubleClick=\{\(event\) => event\.stopPropagation\(\)\}/);

  const app = read("src/App.jsx");
  assert.match(app, /const handleOpenAlbumFromTrack = useCallback/);
  assert.match(app, /const handleOpenArtistFromTrack = useCallback/);
  assert.match(app, /albumIdForTrack\(track\)/);
  assert.match(app, /artistKeyForTrack\(track\)/);
  assert.match(app, /allAlbumsById\.has\(albumId\)/);
  assert.match(app, /allArtistsByKey\.has\(artistKey\)/);
  assert.match(app, /setAlbumDetail\(albumId, backTarget\)/);
  assert.match(app, /setArtistDetail\(artistKey, backTarget\)/);
  assert.match(app, /albumBackTarget\?\.view === "songs"/);
  assert.match(app, /artistBackTarget\?\.view === "songs"/);
  assert.match(app, /onOpenArtistTrack=\{handleOpenArtistFromTrack\}/);
  assert.match(app, /onOpenAlbumTrack=\{handleOpenAlbumFromTrack\}/);
  assert.match(app, /onOpenArtist=\{albumArtistOpenHandler\}/);
  assert.match(app, /onOpenAlbum=\{artistAlbumOpenHandler\}/);

  const albumDetails = read("src/components/AlbumDetails.jsx");
  const artistDetails = read("src/components/ArtistDetails.jsx");
  assert.match(albumDetails, /onClick=\{\(\) => playAlbumTrack\?\.\(album\.tracks\[0\]\)\}/);
  assert.match(albumDetails, /onOpenArtist=\{onOpenArtistTrack\}/);
  assert.match(albumDetails, /onOpenAlbum=\{onOpenAlbumTrack\}/);
  assert.match(artistDetails, /onClick=\{\(\) => playArtistTrack\?\.\(artist\.tracks\[0\]\)\}/);
  assert.match(artistDetails, /onOpenArtist=\{onOpenArtistTrack\}/);
  assert.match(artistDetails, /onOpenAlbum=\{onOpenAlbumTrack\}/);
});

test("multi-selection, playlist assignment, and focused selection remain independent", () => {
  const tracks = [
    { id: 1, title: "One" },
    { id: 2, title: "Two" },
    { id: 3, title: "Three" },
  ];
  assert.deepEqual(toggleSelectedId([], 2), [2]);
  assert.deepEqual(toggleSelectedId([2], 2), []);
  assert.deepEqual(selectAllTrackIds(tracks), [1, 2, 3]);
  assert.deepEqual(toggleAllTrackSelection([1], tracks), [1, 2, 3]);
  assert.deepEqual(pruneSelectedIds([1, 2, 3], [tracks[0], tracks[2]]), [1, 3]);

  const app = read("src/App.jsx");
  const row = read("src/components/TrackRow.jsx");
  assert.match(app, /const \[selectedTrackId, setSelectedTrackId\]/);
  assert.match(app, /const \[selectedTrackIds, setSelectedTrackIds\]/);
  assert.match(app, /selectedTrackIdSet = useMemo/);
  assert.match(app, /handleToggleTrackSelection/);
  assert.match(app, /handleSelectAllTracks/);
  assert.match(app, /handleClearTrackSelection/);
  assert.match(app, /handlePickerAddToPlaylists/);
  assert.match(row, /isChecked = false/);
  assert.match(row, /isSelected = false/);
  assert.match(row, /track-row-checked/);
  assert.match(row, /track-select-checkbox/);

  const css = read("src/App.css");
  assert.match(css, /\.track-row\.selected\s*\{/);
  assert.match(css, /\.track-row\.selected:not\(\.active\)\s*\{/);
  assert.match(css, /\.track-row \.track-link/);
  assert.match(css, /\.track-row \.track-link:hover/);

  const shortcuts = KEYBOARD_SHORTCUT_GROUPS.flatMap((group) =>
    group.items.map((item) => `${item.keys} ${item.action}`),
  ).join("\n");
  for (const expected of [
    "← / → Previous / next track",
    "Ctrl+← / Ctrl+→ Seek backward / forward 5 seconds",
    "↑ / ↓ Focus previous / next visible track without playing",
    "Enter Play the focused track",
  ]) {
    assert.ok(shortcuts.includes(expected), `missing shortcut metadata: ${expected}`);
  }
});
