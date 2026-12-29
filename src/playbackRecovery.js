import {
  errorDedupKey,
  isDeviceError,
  normalizeAudioError,
  isStalePlaybackError,
} from "./playbackErrors.js";
import {
  buildActiveEntries,
  buildCandidates,
  uniqueIds,
} from "./queueUtils.js";

export { isStalePlaybackError };

/**
 * One-pass traversal guard. Every eligible entry can be attempted at most once;
 * entries already marked failed are excluded up front.
 */
export function createTraversalGuard(
  candidates,
  { failedEntryIds = [] } = {},
) {
  const unique = uniqueIds(Array.isArray(candidates) ? candidates : []);
  const excluded = new Set(
    Array.isArray(failedEntryIds) ? failedEntryIds : [],
  );
  const eligible = unique.filter((entryId) => !excluded.has(entryId));
  const attempted = new Set(excluded);
  const failed = new Set(excluded);
  const maxAttempts = eligible.length;
  let attempts = 0;

  return {
    candidates: eligible,
    maxAttempts,
    canAttempt(entryId) {
      return !attempted.has(entryId) && attempts < maxAttempts;
    },
    start(entryId) {
      if (!this.canAttempt(entryId)) return false;
      attempted.add(entryId);
      attempts += 1;
      return true;
    },
    markFailed(entryId) {
      failed.add(entryId);
    },
    isFailed(entryId) {
      return failed.has(entryId);
    },
    isExhausted() {
      return attempts >= maxAttempts;
    },
    get attempts() {
      return attempts;
    },
    get remaining() {
      return maxAttempts - attempts;
    },
  };
}

/**
 * Attempt candidates in order, stopping on success, on a device/engine error,
 * or when stale. Track-specific failures mark the entry failed and continue to
 * the next eligible candidate, bounded to one complete pass.
 */
export async function runCandidateTraversal({
  candidates,
  attempt,
  onTrackFailure = null,
  isCurrent = () => true,
  failedEntryIds = [],
}) {
  const guard = createTraversalGuard(candidates, { failedEntryIds });
  const attemptedEntryIds = [];
  let lastError = null;
  let lastErrorKind = null;

  for (const entryId of guard.candidates) {
    if (!isCurrent()) {
      return {
        ok: false,
        stale: true,
        attempts: guard.attempts,
        attemptedEntryIds,
      };
    }
    if (!guard.start(entryId)) continue;
    attemptedEntryIds.push(entryId);

    let result;
    try {
      result = await attempt(entryId);
    } catch (err) {
      result = {
        ok: false,
        error: err && err.message ? err.message : String(err),
        audioError: normalizeAudioError(err),
      };
    }
    if (result?.stale || !isCurrent()) {
      return {
        ...(result || {}),
        ok: false,
        stale: true,
        attempts: guard.attempts,
        attemptedEntryIds,
      };
    }
    if (result?.ok) {
      return {
        ...result,
        ok: true,
        entryId,
        attempts: guard.attempts,
        attemptedEntryIds,
      };
    }

    const audioError = normalizeAudioError(
      result?.audioError ?? {
        kind: result?.missing ? "file_not_found" : "engine_error",
        message: result?.error || "playback failed",
      },
    );

    if (isDeviceError(audioError)) {
      // Output/engine failures must stop traversal; they are not track faults.
      return {
        ok: false,
        stale: false,
        deviceError: true,
        error: audioError.message,
        audioError,
        entry: result?.entry ?? null,
        track: result?.track ?? null,
        entryId,
        attempts: guard.attempts,
        attemptedEntryIds,
      };
    }

    guard.markFailed(entryId);
    lastError = audioError.message;
    lastErrorKind = audioError.kind;
    if (typeof onTrackFailure === "function") {
      onTrackFailure({ ...(result || {}), audioError }, entryId, guard);
    }
  }

  return {
    ok: false,
    stale: false,
    trackError: true,
    exhausted: true,
    deviceError: false,
    error: lastError || "no playable tracks",
    errorKind: lastErrorKind,
    attempts: guard.attempts,
    attemptedEntryIds,
  };
}

/**
 * Candidates for advancing after a track-specific mid-playback error. The
 * failed current entry is excluded, repeat-all wraps once through the active
 * sequence, and Repeat One does not trap on the failed track.
 */
export function buildErrorCandidates({
  entries,
  shuffle = false,
  playOrder = [],
  currentEntryId = null,
  repeatMode = "off",
  direction = 1,
  excludeEntryIds = [],
}) {
  const sequence = buildActiveEntries(entries, shuffle, playOrder);
  const ids = sequence.map((entry) => entry.entryId);
  if (ids.length === 0) return [];
  const wrap = repeatMode === "all";
  let base;
  if (currentEntryId && ids.includes(currentEntryId)) {
    base = buildCandidates(ids, currentEntryId, direction, wrap);
  } else if (direction < 0) {
    base = ids.slice().reverse();
  } else {
    base = ids.slice();
  }
  const excluded = new Set(excludeEntryIds);
  return uniqueIds(base).filter((entryId) => !excluded.has(entryId));
}

/**
 * Select the queue entry a retry action should target without mutating the
 * queue. Prefers the failed entry, then the current entry, then the first.
 */
export function selectRetryEntry(entries, currentEntryId, preferredEntryId) {
  if (!Array.isArray(entries) || entries.length === 0) return null;
  if (
    preferredEntryId &&
    entries.some((entry) => entry.entryId === preferredEntryId)
  ) {
    return preferredEntryId;
  }
  if (
    currentEntryId &&
    entries.some((entry) => entry.entryId === currentEntryId)
  ) {
    return currentEntryId;
  }
  return entries[0]?.entryId ?? null;
}

/**
 * Small bounded deduplicator used by the controller to prevent duplicate
 * toasts/transitions from repeated error deliveries. Call reset() when the
 * user explicitly retries/restarts playback.
 */
export function createErrorDeduper({ maxEntries = 64 } = {}) {
  const seen = new Set();
  return {
    shouldHandle(error, options = {}) {
      if (!error) return false;
      const key = options.dedupeKey ?? errorDedupKey(error);
      if (seen.has(key)) return false;
      seen.add(key);
      if (seen.size > maxEntries) {
        const oldest = seen.values().next().value;
        seen.delete(oldest);
      }
      return true;
    },
    reset() {
      seen.clear();
    },
    size() {
      return seen.size;
    },
  };
}
