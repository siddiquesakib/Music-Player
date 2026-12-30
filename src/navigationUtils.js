const VALID_VIEWS = new Set(["songs", "albums", "artists", "playlists"]);

export const MAX_NAVIGATION_HISTORY = 100;

function normalizeView(view) {
  return VALID_VIEWS.has(view) ? view : "songs";
}

function normalizeBackTarget(target) {
  if (!target || typeof target !== "object") return null;
  switch (target.view) {
    case "songs":
      return { view: "songs" };
    case "albums":
      return target.albumId != null
        ? { view: "albums", albumId: target.albumId }
        : { view: "albums" };
    case "artists":
      return target.artistKey
        ? { view: "artists", artistKey: target.artistKey }
        : { view: "artists" };
    case "playlist":
      return target.playlistId != null
        ? { view: "playlist", playlistId: target.playlistId }
        : null;
    default:
      return null;
  }
}

function backTargetsEqual(left, right) {
  if (left === right) return true;
  if (!left || !right) return false;
  if (left.view !== right.view) return false;
  if (left.view === "albums") return left.albumId === right.albumId;
  if (left.view === "artists") return left.artistKey === right.artistKey;
  if (left.view === "playlist") return left.playlistId === right.playlistId;
  return true;
}

export function normalizeNavigationEntry(entry = {}) {
  const activeView = normalizeView(entry?.activeView);
  const selectedAlbumId =
    activeView === "albums" && entry?.selectedAlbumId != null
      ? entry.selectedAlbumId
      : null;
  const selectedArtistKey =
    activeView === "artists" && entry?.selectedArtistKey != null
      ? entry.selectedArtistKey
      : null;
  const selectedPlaylistId =
    activeView === "playlists" && entry?.selectedPlaylistId != null
      ? entry.selectedPlaylistId
      : null;
  const albumBackTarget =
    activeView === "albums" && selectedAlbumId != null
      ? normalizeBackTarget(entry?.albumBackTarget)
      : null;
  const artistBackTarget =
    activeView === "artists" && selectedArtistKey != null
      ? normalizeBackTarget(entry?.artistBackTarget)
      : null;
  return {
    activeView,
    selectedAlbumId,
    selectedArtistKey,
    selectedPlaylistId,
    albumBackTarget,
    artistBackTarget,
  };
}

export const INITIAL_NAVIGATION_ENTRY = normalizeNavigationEntry({
  activeView: "songs",
});

export function navigationEntriesEqual(left, right) {
  const a = normalizeNavigationEntry(left);
  const b = normalizeNavigationEntry(right);
  return (
    a.activeView === b.activeView &&
    a.selectedAlbumId === b.selectedAlbumId &&
    a.selectedArtistKey === b.selectedArtistKey &&
    a.selectedPlaylistId === b.selectedPlaylistId &&
    backTargetsEqual(a.albumBackTarget, b.albumBackTarget) &&
    backTargetsEqual(a.artistBackTarget, b.artistBackTarget)
  );
}

export function navigationDestinationsEqual(left, right) {
  const a = normalizeNavigationEntry(left);
  const b = normalizeNavigationEntry(right);
  return (
    a.activeView === b.activeView &&
    a.selectedAlbumId === b.selectedAlbumId &&
    a.selectedArtistKey === b.selectedArtistKey &&
    a.selectedPlaylistId === b.selectedPlaylistId
  );
}

export function createNavigationState(entry = INITIAL_NAVIGATION_ENTRY) {
  return {
    entries: [normalizeNavigationEntry(entry)],
    index: 0,
  };
}

export function currentNavigationEntry(state) {
  if (!state || !Array.isArray(state.entries) || state.entries.length === 0) {
    return INITIAL_NAVIGATION_ENTRY;
  }
  const index = Math.max(0, Math.min(state.index, state.entries.length - 1));
  return state.entries[index];
}

export function canGoBack(state) {
  return Boolean(state && state.index > 0);
}

export function canGoForward(state) {
  return Boolean(
    state && state.index >= 0 && state.index < state.entries.length - 1,
  );
}

export function previousNavigationEntry(state) {
  if (!canGoBack(state)) return null;
  return state.entries[state.index - 1];
}

export function nextNavigationEntry(state) {
  if (!canGoForward(state)) return null;
  return state.entries[state.index + 1];
}

export function navigationReducer(state, action) {
  const currentState =
    state && Array.isArray(state.entries) && state.entries.length > 0
      ? state
      : createNavigationState();

  if (action?.type === "navigate") {
    const nextEntry = normalizeNavigationEntry(action.entry);
    const currentEntry = currentNavigationEntry(currentState);
    if (navigationEntriesEqual(currentEntry, nextEntry)) {
      return currentState;
    }
    let entries = currentState.entries.slice(0, currentState.index + 1);
    entries.push(nextEntry);
    if (entries.length > MAX_NAVIGATION_HISTORY) {
      entries = entries.slice(entries.length - MAX_NAVIGATION_HISTORY);
    }
    return { entries, index: entries.length - 1 };
  }

  if (action?.type === "replace") {
    const nextEntry = normalizeNavigationEntry(action.entry);
    const currentEntry = currentNavigationEntry(currentState);
    if (navigationEntriesEqual(currentEntry, nextEntry)) {
      return currentState;
    }
    const entries = currentState.entries.slice();
    entries[currentState.index] = nextEntry;
    return { ...currentState, entries };
  }

  if (action?.type === "back") {
    if (!canGoBack(currentState)) return currentState;
    return { ...currentState, index: currentState.index - 1 };
  }

  if (action?.type === "forward") {
    if (!canGoForward(currentState)) return currentState;
    return { ...currentState, index: currentState.index + 1 };
  }

  return currentState;
}
