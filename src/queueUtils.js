export const REPEAT_CYCLE = ["off", "all", "one"];

let entryCounter = 0;

export function createQueueEntryId() {
  entryCounter += 1;
  const random = Math.random().toString(36).slice(2, 8);
  return `q-${Date.now().toString(36)}-${entryCounter.toString(36)}-${random}`;
}

export function normalizeRepeatMode(mode) {
  return mode === "one" || mode === "all" ? mode : "off";
}

export function nextRepeatMode(mode) {
  const normalized = normalizeRepeatMode(mode);
  const index = REPEAT_CYCLE.indexOf(normalized);
  return REPEAT_CYCLE[(index + 1) % REPEAT_CYCLE.length];
}

/**
 * Resolve the queue entries in active playback order. When shuffle is active
 * the stored play order is used, with any missing entries appended in queue
 * order so entries can never be silently lost.
 */
export function buildActiveEntries(entries, shuffle, playOrder) {
  if (!Array.isArray(entries)) return [];
  if (!shuffle) return entries;
  const byId = new Map(entries.map((entry) => [entry.entryId, entry]));
  const seen = new Set();
  const ordered = [];
  if (Array.isArray(playOrder)) {
    for (const entryId of playOrder) {
      const entry = byId.get(entryId);
      if (entry && !seen.has(entryId)) {
        seen.add(entryId);
        ordered.push(entry);
      }
    }
  }
  for (const entry of entries) {
    if (!seen.has(entry.entryId)) {
      seen.add(entry.entryId);
      ordered.push(entry);
    }
  }
  return ordered;
}

function boundedRandom(random) {
  const value = typeof random === "function" ? random() : Math.random();
  if (!Number.isFinite(value)) return 0;
  return Math.min(0.999999999, Math.max(0, value));
}

/**
 * Build a shuffled playback order. The current entry (if any) stays first so
 * playback is never interrupted. When alternatives exist, the immediate next
 * entry is prevented from being the same track as the current entry (for
 * intentionally duplicated queue entries).
 */
export function shuffleEntries(entries, currentEntryId, random = Math.random) {
  if (!Array.isArray(entries) || entries.length === 0) return [];
  const currentEntry =
    currentEntryId != null
      ? entries.find((entry) => entry.entryId === currentEntryId) ?? null
      : null;
  const remaining = entries.filter((entry) => entry !== currentEntry);
  for (let i = remaining.length - 1; i > 0; i -= 1) {
    const j = Math.floor(boundedRandom(random) * (i + 1));
    [remaining[i], remaining[j]] = [remaining[j], remaining[i]];
  }
  if (
    currentEntry &&
    remaining.length > 1 &&
    remaining[0].trackId === currentEntry.trackId
  ) {
    const alternative = remaining.findIndex(
      (entry) => entry.trackId !== currentEntry.trackId,
    );
    if (alternative > 0) {
      [remaining[0], remaining[alternative]] = [
        remaining[alternative],
        remaining[0],
      ];
    }
  }
  const ids = remaining.map((entry) => entry.entryId);
  return currentEntry ? [currentEntry.entryId, ...ids] : ids;
}

/**
 * Ensure a shuffled play order contains every queue entry exactly once. An
 * incomplete or invalid saved order is regenerated deterministically from the
 * provided random source.
 */
export function normalizePlayOrder(
  entries,
  currentEntryId,
  playOrder,
  random = Math.random,
) {
  if (!Array.isArray(entries) || entries.length === 0) return [];
  const byId = new Map(entries.map((entry) => [entry.entryId, entry]));
  const seen = new Set();
  const normalized = [];
  if (Array.isArray(playOrder)) {
    for (const entryId of playOrder) {
      if (byId.has(entryId) && !seen.has(entryId)) {
        seen.add(entryId);
        normalized.push(entryId);
      }
    }
  }
  if (normalized.length === entries.length) return normalized;
  return shuffleEntries(entries, currentEntryId, random);
}

/**
 * Candidate entry IDs after `startEntryId` in a playback sequence.
 * `wrap` allows a single full loop through the sequence (repeat all).
 */
export function buildCandidates(
  sequenceIds,
  startEntryId,
  direction = 1,
  wrap = false,
) {
  const total = sequenceIds.length;
  if (total === 0) return [];
  const dir = direction < 0 ? -1 : 1;
  const startIndex = sequenceIds.indexOf(startEntryId);
  if (startIndex < 0) {
    return dir > 0 ? sequenceIds.slice() : sequenceIds.slice().reverse();
  }
  const candidates = [];
  const limit = wrap ? total : total - 1;
  for (let step = 1; step <= limit; step += 1) {
    let index = startIndex + dir * step;
    if (index < 0 || index >= total) {
      if (!wrap) break;
      index = ((index % total) + total) % total;
    }
    candidates.push(sequenceIds[index]);
  }
  return candidates;
}

export function uniqueIds(ids) {
  const seen = new Set();
  const result = [];
  for (const id of ids) {
    if (id != null && !seen.has(id)) {
      seen.add(id);
      result.push(id);
    }
  }
  return result;
}

export function getUpcomingCount(activeEntries, currentEntryId) {
  const index = activeEntries.findIndex(
    (entry) => entry.entryId === currentEntryId,
  );
  if (index < 0) return activeEntries.length;
  return Math.max(0, activeEntries.length - index - 1);
}

export function removeEntry(entries, entryId) {
  const next = entries.filter((entry) => entry.entryId !== entryId);
  return next.length === entries.length ? entries : next;
}

export function insertEntryAfter(entries, newEntry, afterEntryId) {
  const index = afterEntryId
    ? entries.findIndex((entry) => entry.entryId === afterEntryId)
    : -1;
  const insertAt = index >= 0 ? index + 1 : 0;
  return [
    ...entries.slice(0, insertAt),
    newEntry,
    ...entries.slice(insertAt),
  ];
}

export function insertIdAfter(ids, newId, afterId) {
  const index = afterId ? ids.indexOf(afterId) : -1;
  const insertAt = index >= 0 ? index + 1 : 0;
  return [...ids.slice(0, insertAt), newId, ...ids.slice(insertAt)];
}

function moveRelativeWith(items, getId, movedId, targetId, placeAfter) {
  const fromIndex = items.findIndex((item) => getId(item) === movedId);
  if (fromIndex < 0 || movedId === targetId) return items;
  if (!items.some((item) => getId(item) === targetId)) return items;
  const without = items.slice();
  const [moved] = without.splice(fromIndex, 1);
  const targetIndex = without.findIndex((item) => getId(item) === targetId);
  if (targetIndex < 0) return items;
  const insertIndex = targetIndex + (placeAfter ? 1 : 0);
  const next = [
    ...without.slice(0, insertIndex),
    moved,
    ...without.slice(insertIndex),
  ];
  if (next.length === items.length && next.every((item, index) => item === items[index])) {
    return items;
  }
  return next;
}

export function moveEntryRelative(
  entries,
  movedEntryId,
  targetEntryId,
  placeAfter = false,
) {
  return moveRelativeWith(
    entries,
    (entry) => entry.entryId,
    movedEntryId,
    targetEntryId,
    placeAfter,
  );
}

export function moveIdRelative(ids, movedId, targetId, placeAfter = false) {
  return moveRelativeWith(
    ids,
    (id) => id,
    movedId,
    targetId,
    placeAfter,
  );
}

function moveByOffsetWith(items, getId, id, offset) {
  const index = items.findIndex((item) => getId(item) === id);
  const targetIndex = index + offset;
  if (index < 0 || targetIndex < 0 || targetIndex >= items.length) return items;
  const next = items.slice();
  [next[index], next[targetIndex]] = [next[targetIndex], next[index]];
  return next;
}

export function moveEntryByOffset(entries, entryId, offset) {
  return moveByOffsetWith(entries, (entry) => entry.entryId, entryId, offset);
}

export function moveIdByOffset(ids, entryId, offset) {
  return moveByOffsetWith(ids, (id) => id, entryId, offset);
}
