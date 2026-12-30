import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  INITIAL_NAVIGATION_ENTRY,
  MAX_NAVIGATION_HISTORY,
  canGoBack,
  canGoForward,
  createNavigationState,
  currentNavigationEntry,
  navigationDestinationsEqual,
  navigationEntriesEqual,
  navigationReducer,
  normalizeNavigationEntry,
  previousNavigationEntry,
} from "../src/navigationUtils.js";
import {
  playlistTracksForContextAction,
  pruneSelectedIds,
} from "../src/selectionUtils.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

function navigate(state, entry) {
  return navigationReducer(state, { type: "navigate", entry });
}

test("navigation history supports back, forward, boundaries, and disabled states", () => {
  let state = createNavigationState();
  assert.deepEqual(currentNavigationEntry(state), INITIAL_NAVIGATION_ENTRY);
  assert.equal(canGoBack(state), false);
  assert.equal(canGoForward(state), false);
  assert.equal(previousNavigationEntry(state), null);

  state = navigate(state, { activeView: "albums" });
  assert.equal(currentNavigationEntry(state).activeView, "albums");
  assert.equal(canGoBack(state), true);
  assert.equal(canGoForward(state), false);

  state = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:one",
    albumBackTarget: { view: "albums" },
  });
  assert.equal(currentNavigationEntry(state).selectedAlbumId, "album:one");

  const backed = navigationReducer(state, { type: "back" });
  assert.equal(currentNavigationEntry(backed).activeView, "albums");
  assert.equal(currentNavigationEntry(backed).selectedAlbumId, null);
  assert.equal(canGoBack(backed), true);
  assert.equal(canGoForward(backed), true);

  const backAgain = navigationReducer(backed, { type: "back" });
  assert.equal(currentNavigationEntry(backAgain).activeView, "songs");
  assert.equal(canGoBack(backAgain), false);
  assert.equal(canGoForward(backAgain), true);
  assert.equal(
    navigationReducer(backAgain, { type: "back" }),
    backAgain,
    "back at history start must be a no-op",
  );

  const forwarded = navigationReducer(backAgain, { type: "forward" });
  assert.equal(currentNavigationEntry(forwarded).activeView, "albums");
  const forwardedAgain = navigationReducer(forwarded, { type: "forward" });
  assert.equal(
    currentNavigationEntry(forwardedAgain).selectedAlbumId,
    "album:one",
  );
  assert.equal(
    navigationReducer(forwardedAgain, { type: "forward" }),
    forwardedAgain,
    "forward at history end must be a no-op",
  );
});

test("navigation history keeps multiple consecutive entries and truncates forward entries", () => {
  let state = createNavigationState({ activeView: "songs" });
  state = navigate(state, { activeView: "albums" });
  state = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:a",
    albumBackTarget: { view: "albums" },
  });
  state = navigate(state, {
    activeView: "artists",
    selectedArtistKey: "artist:b",
    artistBackTarget: { view: "albums", albumId: "album:a" },
  });
  state = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:c",
    albumBackTarget: { view: "artists", artistKey: "artist:b" },
  });
  assert.equal(state.entries.length, 5);
  assert.equal(state.index, 4);

  state = navigationReducer(state, { type: "back" });
  assert.equal(currentNavigationEntry(state).selectedArtistKey, "artist:b");
  assert.equal(canGoForward(state), true);
  state = navigationReducer(state, { type: "back" });
  assert.equal(currentNavigationEntry(state).selectedAlbumId, "album:a");
  assert.equal(canGoForward(state), true);

  state = navigate(state, {
    activeView: "artists",
    selectedArtistKey: "artist:other",
    artistBackTarget: { view: "artists" },
  });
  assert.equal(state.entries.length, 4);
  assert.equal(state.index, 3);
  assert.equal(canGoForward(state), false, "new navigation must truncate forward history");
  assert.equal(currentNavigationEntry(state).selectedArtistKey, "artist:other");
});

test("album and artist detail context survives repeated back and forward navigation", () => {
  let state = createNavigationState();
  state = navigate(state, { activeView: "albums" });
  state = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:first",
    albumBackTarget: { view: "albums" },
  });
  state = navigate(state, {
    activeView: "artists",
    selectedArtistKey: "artist:one",
    artistBackTarget: { view: "albums", albumId: "album:first" },
  });
  state = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:second",
    albumBackTarget: { view: "artists", artistKey: "artist:one" },
  });

  const backToArtist = navigationReducer(state, { type: "back" });
  const artistEntry = currentNavigationEntry(backToArtist);
  assert.equal(artistEntry.activeView, "artists");
  assert.equal(artistEntry.selectedArtistKey, "artist:one");
  assert.deepEqual(artistEntry.artistBackTarget, {
    view: "albums",
    albumId: "album:first",
  });

  const backToAlbum = navigationReducer(backToArtist, { type: "back" });
  assert.equal(currentNavigationEntry(backToAlbum).selectedAlbumId, "album:first");
  assert.deepEqual(
    currentNavigationEntry(backToAlbum).albumBackTarget,
    { view: "albums" },
  );

  const forwardToArtist = navigationReducer(backToAlbum, { type: "forward" });
  assert.equal(currentNavigationEntry(forwardToArtist).selectedArtistKey, "artist:one");
  const forwardToAlbum = navigationReducer(forwardToArtist, { type: "forward" });
  assert.equal(currentNavigationEntry(forwardToAlbum).selectedAlbumId, "album:second");
  assert.deepEqual(
    currentNavigationEntry(forwardToAlbum).albumBackTarget,
    { view: "artists", artistKey: "artist:one" },
  );

  // Destination comparisons ignore originating-view context so a detail Back
  // action can pop the previous history entry instead of creating a duplicate.
  assert.equal(
    navigationDestinationsEqual(
      { activeView: "artists", selectedArtistKey: "artist:one" },
      {
        activeView: "artists",
        selectedArtistKey: "artist:one",
        artistBackTarget: { view: "albums", albumId: "album:first" },
      },
    ),
    true,
  );
});

test("navigation history ignores duplicate entries and state-only updates", () => {
  const initial = createNavigationState();
  const same = navigate(initial, { activeView: "songs" });
  assert.equal(same, initial, "same destination must not add a history entry");

  let state = navigate(initial, {
    activeView: "albums",
    selectedAlbumId: "album:a",
    albumBackTarget: { view: "albums" },
  });
  const lengthBefore = state.entries.length;
  const duplicate = navigate(state, {
    activeView: "albums",
    selectedAlbumId: "album:a",
    albumBackTarget: { view: "albums" },
  });
  assert.equal(duplicate, state, "identical view entry must not add history");
  assert.equal(duplicate.entries.length, lengthBefore);

  // Replacing a view with an equivalent entry is also a no-op.
  assert.equal(
    navigationReducer(state, {
      type: "replace",
      entry: {
        activeView: "albums",
        selectedAlbumId: "album:a",
        albumBackTarget: { view: "albums" },
      },
    }),
    state,
  );

  assert.equal(
    navigationEntriesEqual(
      { activeView: "albums", selectedAlbumId: "album:a", albumBackTarget: { view: "songs" } },
      { activeView: "albums", selectedAlbumId: "album:a", albumBackTarget: { view: "albums" } },
    ),
    false,
    "different return context should be distinguishable when restoring history",
  );
  assert.equal(normalizeNavigationEntry({ activeView: "unknown" }).activeView, "songs");
  assert.equal(
    normalizeNavigationEntry({ activeView: "songs", selectedAlbumId: "stale" })
      .selectedAlbumId,
    null,
  );
  assert.equal(MAX_NAVIGATION_HISTORY, 100);

  let capped = createNavigationState();
  for (let index = 0; index < MAX_NAVIGATION_HISTORY + 8; index += 1) {
    capped = navigate(capped, {
      activeView: "albums",
      selectedAlbumId: `album:${index}`,
      albumBackTarget: { view: "albums" },
    });
  }
  assert.equal(capped.entries.length, MAX_NAVIGATION_HISTORY);
  assert.equal(capped.index, MAX_NAVIGATION_HISTORY - 1);
  assert.equal(canGoBack(capped), true);
});

test("top bar history controls expose correct disabled states and app uses state history", () => {
  const topbar = read("src/components/TopBar.jsx");
  const app = read("src/App.jsx");
  const pkg = read("package.json");
  const css = read("src/App.css");

  assert.match(topbar, /aria-label="Navigation history"/);
  assert.match(topbar, /aria-label="Back"[\s\S]*?disabled=\{!canGoBack \|\| !onBack\}/);
  assert.match(topbar, /aria-label="Forward"[\s\S]*?disabled=\{!canGoForward \|\| !onForward\}/);
  assert.match(topbar, /onClick=\{onBack\}/);
  assert.match(topbar, /onClick=\{onForward\}/);

  assert.match(app, /useReducer\(\s*navigationReducer,\s*INITIAL_NAVIGATION_ENTRY,\s*createNavigationState/);
  assert.match(app, /const \{[\s\S]*?activeView,[\s\S]*?selectedAlbumId,[\s\S]*?selectedArtistKey,[\s\S]*?selectedPlaylistId,[\s\S]*?albumBackTarget,[\s\S]*?artistBackTarget,[\s\S]*?\} = navigationEntry/);
  assert.match(app, /canGoBack=\{historyCanGoBack\}/);
  assert.match(app, /canGoForward=\{historyCanGoForward\}/);
  assert.match(app, /onBack=\{handleHistoryBack\}/);
  assert.match(app, /onForward=\{handleHistoryForward\}/);
  assert.match(app, /const handleHistoryBack = useCallback/);
  assert.match(app, /const handleHistoryForward = useCallback/);
  assert.match(app, /const goBackTo = useCallback/);
  assert.match(app, /navigationDestinationsEqual\(previous, target\)/);
  assert.match(app, /const navigateTo = useCallback/);
  assert.match(app, /dispatchNavigation\(\{ type: "navigate", entry \}\)/);
  assert.match(app, /dispatchNavigation\(\{ type: "back" \}\)/);
  assert.match(app, /dispatchNavigation\(\{ type: "forward" \}\)/);
  assert.match(app, /dispatchNavigation\(\{ type: "replace", entry \}\)/);
  assert.match(app, /replaceNavigation\(\{ activeView: "songs" \}\)/);

  // Browser/WebView history is never used for application navigation.
  assert.doesNotMatch(app, /window\.history|history\.pushState|history\.replaceState|popstate/);
  assert.doesNotMatch(topbar, /window\.history|history\.pushState|history\.replaceState/);
  assert.doesNotMatch(pkg, /react-router/);

  // Navigation actions must not touch playback, queue, device, or volume.
  const navigateBlock = app.slice(
    app.indexOf("const navigateTo = useCallback"),
    app.indexOf("const handleSelectNav = useCallback"),
  );
  assert.doesNotMatch(
    navigateBlock,
    /playContext|playNow|togglePlay|setVolume|save_volume|outputDevice|addToQueue|save_queue/,
  );
  assert.match(navigateBlock, /dispatchNavigation/);
  assert.match(navigateBlock, /setSelectedTrackId\(null\)/);

  // Non-navigation state changes do not dispatch history actions.
  const searchBlock = app.slice(
    app.indexOf("const handleFilterChange = useCallback"),
    app.indexOf("const setAlbumDetail = useCallback"),
  );
  assert.doesNotMatch(searchBlock, /dispatchNavigation|navigateTo\(/);
  assert.match(app, /const \[searchQuery, setSearchQuery\] = useState/);
  assert.match(app, /const \[filters, setFilters\] = useState/);
  assert.match(app, /const \[sort, setSort\] = useState/);
  assert.match(app, /const \[selectedTrackIds, setSelectedTrackIds\] = useState/);

  assert.match(css, /\.topbar-leading\s*\{/);
  assert.match(css, /\.history-nav-button\s*\{/);
  assert.match(css, /\.history-nav-button:disabled\s*\{/);
});

test("contextual track-menu playlist resolver uses selection or clicked track", () => {
  const clicked = { id: 1, title: "Clicked" };
  const selectedA = { id: 2, title: "Selected A" };
  const selectedB = { id: 3, title: "Selected B" };

  assert.deepEqual(playlistTracksForContextAction(clicked, []), [clicked]);
  assert.deepEqual(playlistTracksForContextAction(clicked, null), [clicked]);
  assert.deepEqual(playlistTracksForContextAction(null, []), []);
  assert.deepEqual(playlistTracksForContextAction(undefined, undefined), []);

  const selection = [selectedA, selectedB, null];
  const result = playlistTracksForContextAction(clicked, selection);
  assert.deepEqual(result, [selectedA, selectedB]);
  assert.equal(result.includes(clicked), false, "clicked unselected track must not replace selection");
  assert.equal(selection.length, 3, "source selection array must not be mutated");
  assert.deepEqual(playlistTracksForContextAction(clicked, [selectedA]), [selectedA]);

  // Search/filter pruning still applies to the current selection.
  assert.deepEqual(
    pruneSelectedIds([clicked.id, selectedA.id], [clicked, selectedA]),
    [clicked.id, selectedA.id],
  );
  assert.deepEqual(pruneSelectedIds([clicked.id, selectedA.id], [selectedA]), [
    selectedA.id,
  ]);
});

test("contextual Add to Playlist is wired consistently across menu locations", () => {
  const app = read("src/App.jsx");
  const trackRow = read("src/components/TrackRow.jsx");
  const trackList = read("src/components/TrackList.jsx");
  const albumDetails = read("src/components/AlbumDetails.jsx");
  const artistDetails = read("src/components/ArtistDetails.jsx");
  const playlistDetails = read("src/components/PlaylistDetails.jsx");
  const menu = read("src/components/TrackActionsMenu.jsx");
  const picker = read("src/components/PlaylistPickerDialog.jsx");
  const library = read("src-tauri/src/library.rs");

  const addBlock = app.slice(
    app.indexOf("onAddToPlaylist: (track) => {"),
    app.indexOf("}),\n    [addToQueue, playNext, playNow, selectedTracks]"),
  );
  assert.match(addBlock, /playlistTracksForContextAction\(track, selectedTracks\)/);
  assert.match(addBlock, /setPlaylistPickerTracks\(tracks\)/);
  assert.doesNotMatch(
    addBlock,
    /setSelectedTrackIds|toggleSelectedId|\[track\]/,
    "opening the picker must not reset selection or force single track",
  );
  assert.match(app, /\[addToQueue, playNext, playNow, selectedTracks\]/);
  assert.match(app, /const playlistTrackActions = useMemo\([\s\S]*?\.\.\.trackActions/);

  // Every existing track context-menu location receives the shared actions.
  assert.ok((app.match(/trackActions=\{trackActions\}/g) || []).length >= 3);
  assert.match(app, /trackActions=\{playlistTrackActions\}/);
  assert.match(albumDetails, /trackActions=\{trackActions\}/);
  assert.match(artistDetails, /trackActions=\{trackActions\}/);
  assert.match(playlistDetails, /trackActions=\{trackActions\}/);
  assert.match(trackList, /actions=\{trackActions\}/);
  assert.match(trackRow, /<TrackActionsMenu track=\{track\} actions=\{actions\} \/>/);
  assert.match(menu, /label: "Add to Playlist"/);
  assert.match(menu, /function handleItemClick\(item\) \{[\s\S]*?closeMenu\(\);[\s\S]*?item\.run\?\.\(track\);/);
  assert.doesNotMatch(menu, /setSelected|selectedTrack/, "menu click must not clear selection");

  // Picker, atomic multi-playlist backend, duplicate skip, ordering, and feedback remain.
  assert.match(app, /tracks=\{playlistPickerTracks\}/);
  assert.match(app, /onAddToPlaylists=\{handlePickerAddToPlaylists\}/);
  assert.match(app, /addTracksToPlaylists\(\s*playlistIds,\s*tracks\.map\(\(track\) => track\.id\)/);
  assert.match(app, /No changes: the selected/);
  assert.match(app, /skippedExisting/);
  assert.match(picker, /\$\{targetTracks\.length\} selected tracks/);
  assert.match(picker, /Create &amp; Add/);
  assert.match(library, /pub fn add_tracks_to_playlists/);
  assert.match(library, /skipped_existing|skippedExisting/);
  assert.match(library, /existing playlist membership|already in/i);
});
