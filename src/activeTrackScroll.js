export function getActiveTrackVisibility({
  activeTrack,
  activeTrackPath,
  visibleTracks = [],
  libraryLoaded = true,
}) {
  if (!libraryLoaded || !activeTrackPath) return "none";
  if (!activeTrack) return "unavailable";
  if (activeTrack.offline) return "offline";
  if (
    Array.isArray(visibleTracks) &&
    visibleTracks.some((track) => track?.path === activeTrackPath)
  ) {
    return "visible";
  }
  return "hidden";
}

export function centeredScrollTop({
  rowTop,
  rowHeight,
  containerTop,
  scrollTop,
  containerHeight,
  scrollHeight,
}) {
  const safeRowTop = Number.isFinite(rowTop) ? rowTop : 0;
  const safeRowHeight = Number.isFinite(rowHeight) ? rowHeight : 0;
  const safeContainerTop = Number.isFinite(containerTop) ? containerTop : 0;
  const safeScrollTop = Number.isFinite(scrollTop) ? scrollTop : 0;
  const safeContainerHeight = Math.max(
    0,
    Number.isFinite(containerHeight) ? containerHeight : 0,
  );
  const safeScrollHeight = Math.max(
    0,
    Number.isFinite(scrollHeight) ? scrollHeight : 0,
  );
  const rowCenterInContent =
    safeRowTop - safeContainerTop + safeScrollTop + safeRowHeight / 2;
  const maxScrollTop = Math.max(0, safeScrollHeight - safeContainerHeight);
  return Math.max(
    0,
    Math.min(maxScrollTop, Math.round(rowCenterInContent - safeContainerHeight / 2)),
  );
}
