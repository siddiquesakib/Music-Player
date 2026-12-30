export function toggleSelectedId(selectedIds, trackId) {
  if (trackId == null) return selectedIds;
  return selectedIds.includes(trackId)
    ? selectedIds.filter((id) => id !== trackId)
    : [...selectedIds, trackId];
}

export function selectAllTrackIds(tracks) {
  if (!Array.isArray(tracks)) return [];
  const ids = [];
  const seen = new Set();
  for (const track of tracks) {
    const id = track?.id;
    if (id == null || seen.has(id)) continue;
    seen.add(id);
    ids.push(id);
  }
  return ids;
}

export function pruneSelectedIds(selectedIds, tracks) {
  const visibleIds = new Set(selectAllTrackIds(tracks));
  const next = selectedIds.filter((id) => visibleIds.has(id));
  return next.length === selectedIds.length ? selectedIds : next;
}

export function toggleAllTrackSelection(selectedIds, tracks) {
  const visibleIds = selectAllTrackIds(tracks);
  const selectedSet = new Set(selectedIds);
  const allVisibleSelected =
    visibleIds.length > 0 && visibleIds.every((id) => selectedSet.has(id));
  if (allVisibleSelected) {
    const visibleSet = new Set(visibleIds);
    return selectedIds.filter((id) => !visibleSet.has(id));
  }
  const next = [...selectedIds];
  for (const id of visibleIds) {
    if (!selectedSet.has(id)) next.push(id);
  }
  return next;
}

export function nextFocusedTrackId(tracks, focusedId, direction) {
  if (!Array.isArray(tracks) || tracks.length === 0) return null;
  const delta = Number(direction) < 0 ? -1 : 1;
  const currentIndex = tracks.findIndex((track) => track?.id === focusedId);
  if (currentIndex < 0) {
    return delta > 0
      ? tracks[0]?.id ?? null
      : tracks[tracks.length - 1]?.id ?? null;
  }
  const nextIndex = Math.max(
    0,
    Math.min(tracks.length - 1, currentIndex + delta),
  );
  return tracks[nextIndex]?.id ?? null;
}

export function playlistTracksForContextAction(track, selectedTracks = []) {
  const selected = Array.isArray(selectedTracks)
    ? selectedTracks.filter(Boolean)
    : [];
  if (selected.length > 0) return selected;
  return track ? [track] : [];
}

export function removeIdsFromSelection(selectedIds, trackIds) {
  const remove = new Set(trackIds);
  const next = selectedIds.filter((id) => !remove.has(id));
  return next.length === selectedIds.length ? selectedIds : next;
}
