/**
 * Pure helpers for persistent volume and paused playback-session restoration.
 * Kept dependency-free for Node tests.
 */

export const DEFAULT_VOLUME = 100;
export const POSITION_CHECKPOINT_INTERVAL_MS = 5000;
export const SESSION_SAVE_DEBOUNCE_MS = 300;

export function clampVolume(value, fallback = DEFAULT_VOLUME) {
  const number = Number(value);
  if (!Number.isFinite(number)) return fallback;
  return Math.max(0, Math.min(100, Math.round(number)));
}

/**
 * Normalize the backend `get_saved_volume` response. Missing/invalid values
 * use the default; the caller must not write the default back during startup.
 */
export function normalizeSavedVolume(raw) {
  if (raw == null || raw === "") {
    return { volume: DEFAULT_VOLUME, hasSaved: false };
  }
  const number = Number(raw);
  if (!Number.isFinite(number)) {
    return { volume: DEFAULT_VOLUME, hasSaved: false };
  }
  return { volume: clampVolume(number), hasSaved: true };
}

/**
 * Startup safety: only persist a user-driven change after hydration, when the
 * engine state matches the user's latest requested value and differs from the
 * already-saved baseline (so restoring 55% never writes the 100% default back).
 */
export function shouldPersistVolumeChange({
  hydrated = false,
  userChanged = false,
  currentVolume,
  requestedVolume,
  lastSavedVolume,
}) {
  if (!hydrated || !userChanged) return false;
  if (
    !Number.isFinite(Number(currentVolume)) ||
    !Number.isFinite(Number(requestedVolume))
  ) {
    return false;
  }
  const current = clampVolume(currentVolume);
  const requested = clampVolume(requestedVolume);
  if (current !== requested) return false;
  if (lastSavedVolume == null || !Number.isFinite(Number(lastSavedVolume))) {
    return true;
  }
  return current !== clampVolume(lastSavedVolume);
}

export function normalizePlaybackSession(raw) {
  if (!raw || typeof raw !== "object") {
    return { trackId: null, entryId: null, positionMs: 0, revision: 0 };
  }
  const trackNumber = Number(raw.trackId);
  const trackId =
    Number.isInteger(trackNumber) && trackNumber > 0 ? trackNumber : null;
  const entryId =
    typeof raw.entryId === "string" && raw.entryId.trim()
      ? raw.entryId.trim()
      : null;
  const positionNumber = Number(raw.positionMs);
  const positionMs =
    Number.isFinite(positionNumber) && positionNumber > 0
      ? Math.floor(positionNumber)
      : 0;
  const revisionNumber = Number(raw.revision);
  const revision =
    Number.isFinite(revisionNumber) && revisionNumber > 0
      ? Math.floor(revisionNumber)
      : 0;
  return { trackId, entryId, positionMs, revision };
}

export function clampSessionPosition(positionMs, durationMs) {
  const position = Number.isFinite(Number(positionMs))
    ? Math.max(0, Math.floor(Number(positionMs)))
    : 0;
  const duration = Number(durationMs);
  if (Number.isFinite(duration) && duration > 0) {
    return Math.min(position, Math.floor(duration));
  }
  return position;
}

function getTrack(trackById, trackId) {
  if (!trackById) return null;
  if (typeof trackById.get === "function") return trackById.get(trackId) ?? null;
  return trackById[trackId] ?? null;
}

/**
 * Choose the entry to restore in a paused state. Candidate order:
 *   1. saved session entry, 2. queue current entry, 3. entries with the saved
 *   track id, 4. remaining queue entries in order, 5. saved track when the
 *   queue is empty (creating a new entry).
 * Deleted/missing/inaccessible tracks are skipped via `isTrackAvailable`.
 * The saved position is only reused for the same track id.
 */
export async function resolveRestoredSession({
  entries = [],
  currentEntryId = null,
  session = null,
  trackById,
  isTrackAvailable,
}) {
  const normalizedSession = normalizePlaybackSession(session);
  const validEntries = (Array.isArray(entries) ? entries : []).filter(
    (entry) =>
      entry &&
      typeof entry.entryId === "string" &&
      entry.entryId &&
      Number.isFinite(Number(entry.trackId)),
  );
  const normalizedEntries = validEntries.map((entry) => ({
    entryId: entry.entryId,
    trackId: Number(entry.trackId),
  }));
  const findEntry = (entryId) =>
    entryId
      ? normalizedEntries.find((entry) => entry.entryId === entryId) ?? null
      : null;

  const orderedEntries = [];
  const seenEntryIds = new Set();
  const pushEntry = (entry) => {
    if (!entry || seenEntryIds.has(entry.entryId)) return;
    seenEntryIds.add(entry.entryId);
    orderedEntries.push(entry);
  };
  pushEntry(findEntry(normalizedSession.entryId));
  pushEntry(findEntry(currentEntryId));
  if (normalizedSession.trackId != null) {
    for (const entry of normalizedEntries) {
      if (entry.trackId === normalizedSession.trackId) pushEntry(entry);
    }
  }
  for (const entry of normalizedEntries) pushEntry(entry);

  const availabilityCache = new Map();
  async function checkTrack(trackId) {
    const track = getTrack(trackById, trackId);
    if (!track?.path) return null;
    if (!availabilityCache.has(trackId)) {
      availabilityCache.set(
        trackId,
        Promise.resolve(isTrackAvailable ? isTrackAvailable(trackId) : true).catch(
          () => false,
        ),
      );
    }
    const available = await availabilityCache.get(trackId);
    return available ? track : null;
  }

  for (const entry of orderedEntries) {
    const track = await checkTrack(entry.trackId);
    if (!track) continue;
    const sameTrack =
      normalizedSession.trackId != null &&
      entry.trackId === normalizedSession.trackId;
    return {
      entryId: entry.entryId,
      trackId: entry.trackId,
      positionMs: sameTrack
        ? clampSessionPosition(normalizedSession.positionMs, track.durationMs)
        : 0,
      isNewEntry: false,
    };
  }

  if (normalizedSession.trackId != null) {
    const track = await checkTrack(normalizedSession.trackId);
    if (track) {
      return {
        entryId: null,
        trackId: normalizedSession.trackId,
        positionMs: clampSessionPosition(
          normalizedSession.positionMs,
          track.durationMs,
        ),
        isNewEntry: true,
      };
    }
  }
  return null;
}

/**
 * Decide whether a playback-position checkpoint should be written now.
 * Position events are frequent, so while playing we only save every
 * `intervalMs`; pauses, stops, track transitions, and explicit transitions
 * (`force`) save immediately.
 */
export function shouldSaveCheckpoint({
  now,
  lastSavedAt = 0,
  status = "stopped",
  previousStatus = null,
  positionMs = 0,
  lastSavedPositionMs = 0,
  intervalMs = POSITION_CHECKPOINT_INTERVAL_MS,
  force = false,
}) {
  if (force) return true;
  const currentTime = Number.isFinite(Number(now)) ? Number(now) : 0;
  const savedTime = Number.isFinite(Number(lastSavedAt))
    ? Number(lastSavedAt)
    : 0;
  if (previousStatus != null && previousStatus !== status) {
    return true;
  }
  if (status === "playing") {
    return currentTime - savedTime >= intervalMs;
  }
  if (status === "paused") {
    const position = Number.isFinite(Number(positionMs))
      ? Number(positionMs)
      : 0;
    const savedPosition = Number.isFinite(Number(lastSavedPositionMs))
      ? Number(lastSavedPositionMs)
      : 0;
    return Math.abs(position - savedPosition) >= intervalMs;
  }
  return false;
}

/**
 * Decide whether the startup session restoration effect should run.
 *
 * Crucially, this must not depend on cumulative command-sequence counters:
 * React StrictMode runs effect cleanup during initial mount, which bumps the
 * request sequence without any user playback intent. Using that counter as a
 * guard caused saved sessions to be silently discarded in development builds.
 */
export function canRestorePlaybackSession({
  hydrated = false,
  libraryReady = false,
  sessionLoaded = false,
  alreadyApplied = false,
  queuePersistenceReady = false,
  hasSavedSession = false,
  engineHasPath = false,
  playbackIntent = false,
  pendingPlayRequests = 0,
} = {}) {
  if (!hydrated || !libraryReady || !sessionLoaded || alreadyApplied) {
    return false;
  }
  if (!queuePersistenceReady || !hasSavedSession) return false;
  if (engineHasPath || playbackIntent) return false;
  if (Number(pendingPlayRequests) > 0) return false;
  return true;
}

export function getRestoredResumePosition({
  restored = null,
  entryId = null,
  durationMs = null,
} = {}) {
  if (!restored || !entryId || restored.entryId !== entryId) return 0;
  const position = Number(restored.positionMs);
  if (!Number.isFinite(position) || position <= 0) return 0;
  return clampSessionPosition(position, durationMs);
}

export function buildPlaybackSessionPayload(
  { trackId = null, entryId = null, positionMs = 0 },
  revision = 0,
) {
  const normalized = normalizePlaybackSession({
    trackId,
    entryId,
    positionMs,
    revision,
  });
  return {
    trackId: normalized.trackId,
    entryId: normalized.entryId,
    positionMs: normalized.positionMs,
    revision: normalized.revision,
  };
}
