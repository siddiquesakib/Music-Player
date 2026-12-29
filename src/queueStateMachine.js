import { buildActiveEntries, buildCandidates, uniqueIds } from "./queueUtils.js";

/** Resolve the optimistic UI current entry without mutating committed state. */
export function selectEffectiveCurrentEntryId(
  pendingEntryId,
  committedEntryId,
  entries,
) {
  if (
    pendingEntryId &&
    Array.isArray(entries) &&
    entries.some((entry) => entry.entryId === pendingEntryId)
  ) {
    return pendingEntryId;
  }
  return committedEntryId ?? null;
}

/**
 * Shared next-candidate calculation for manual Next and automatic completion,
 * including the detached-current case after the current entry was removed.
 */
export function getNextCandidates({
  queue,
  effectiveCurrentId = null,
  detached = null,
}) {
  const sequence = buildActiveEntries(
    queue.entries,
    queue.shuffle,
    queue.playOrder,
  );
  const ids = sequence.map((entry) => entry.entryId);
  if (ids.length === 0) return [];
  const wrap = queue.repeatMode === "all";

  if (effectiveCurrentId && ids.includes(effectiveCurrentId)) {
    return buildCandidates(ids, effectiveCurrentId, 1, wrap);
  }

  const detachedNext = detached?.nextEntryId;
  if (detachedNext && ids.includes(detachedNext)) {
    return uniqueIds([
      detachedNext,
      ...buildCandidates(ids, detachedNext, 1, wrap),
    ]);
  }
  if (detached && !wrap) {
    // The current entry was removed and there is no upcoming entry left;
    // Repeat Off / One stops consistently for both Next and auto-advance.
    return [];
  }
  const startId = ids[0];
  return uniqueIds([
    startId,
    ...buildCandidates(ids, startId, 1, wrap),
  ]);
}

export function canGoNext(options) {
  return getNextCandidates(options).length > 0;
}

export function canGoPrevious({
  effectiveCurrentId = null,
  committedCurrentId = null,
  statePath = null,
}) {
  return Boolean(effectiveCurrentId || committedCurrentId || statePath);
}

/**
 * Commit currentEntryId only after playback success. If the target entry was
 * removed while playback was starting, the queue stays detached (current null).
 */
export function applySuccessfulPlay(queue, entryId) {
  const stillQueued = queue.entries.some((entry) => entry.entryId === entryId);
  if (!stillQueued) {
    return queue.currentEntryId == null
      ? queue
      : { ...queue, currentEntryId: null };
  }
  return queue.currentEntryId === entryId
    ? queue
    : { ...queue, currentEntryId: entryId };
}

/** Stale or unmounted play requests must never touch controller state. */
export function shouldApplyPlayResult({ mounted, token, currentToken }) {
  return Boolean(mounted) && token === currentToken;
}
