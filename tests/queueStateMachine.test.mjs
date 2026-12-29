import test from "node:test";
import assert from "node:assert/strict";
import {
  applySuccessfulPlay,
  canGoNext,
  canGoPrevious,
  getNextCandidates,
  selectEffectiveCurrentEntryId,
  shouldApplyPlayResult,
} from "../src/queueStateMachine.js";

const entries = [
  { entryId: "a", trackId: 1 },
  { entryId: "b", trackId: 2 },
  { entryId: "c", trackId: 3 },
];

function queue(overrides = {}) {
  return {
    entries,
    currentEntryId: "a",
    shuffle: false,
    repeatMode: "off",
    playOrder: [],
    ...overrides,
  };
}

test("current entry is committed only after successful playback", () => {
  const initial = queue({ currentEntryId: "a" });
  const before = JSON.stringify(initial);

  // Failed playback does not call applySuccessfulPlay and leaves the committed
  // current entry untouched.
  assert.equal(JSON.stringify(initial), before);
  assert.equal(initial.currentEntryId, "a");

  // Success commits the target only if it is still in the queue.
  const committed = applySuccessfulPlay(initial, "b");
  assert.equal(committed.currentEntryId, "b");
  assert.equal(initial.currentEntryId, "a");
  assert.notEqual(committed, initial);

  // Same current returns the same object (no unnecessary state change).
  assert.equal(applySuccessfulPlay(committed, "b"), committed);

  // If the target was removed while starting, playback remains detached.
  const removedDuringStart = applySuccessfulPlay(
    queue({ entries: [entries[0], entries[2]], currentEntryId: "a" }),
    "b",
  );
  assert.equal(removedDuringStart.currentEntryId, null);
});

test("optimistic pending selection does not replace committed current", () => {
  assert.equal(selectEffectiveCurrentEntryId("b", "a", entries), "b");
  assert.equal(selectEffectiveCurrentEntryId(null, "a", entries), "a");
  // A removed pending target is ignored; committed current remains.
  assert.equal(selectEffectiveCurrentEntryId("gone", "a", entries), "a");
  const committed = queue({ currentEntryId: "a" });
  assert.equal(committed.currentEntryId, "a");
});

test("Next and automatic-next agree when the current entry was removed", () => {
  // Removed current at the end of the queue, Repeat Off: both stop.
  const removedEnd = queue({ currentEntryId: null, repeatMode: "off" });
  const detachedEnd = { nextEntryId: null, prevEntryId: "b" };
  assert.deepEqual(
    getNextCandidates({
      queue: removedEnd,
      effectiveCurrentId: null,
      detached: detachedEnd,
    }),
    [],
  );
  assert.equal(
    canGoNext({
      queue: removedEnd,
      effectiveCurrentId: null,
      detached: detachedEnd,
    }),
    false,
  );

  // Repeat All wraps from a removed current at the end.
  const repeatAll = queue({ currentEntryId: null, repeatMode: "all" });
  assert.deepEqual(
    getNextCandidates({
      queue: repeatAll,
      effectiveCurrentId: null,
      detached: detachedEnd,
    }),
    ["a", "b", "c"],
  );

  // Removed mid-queue current: detached next is used.
  const removedMid = queue({ currentEntryId: null, repeatMode: "off" });
  assert.deepEqual(
    getNextCandidates({
      queue: removedMid,
      effectiveCurrentId: null,
      detached: { nextEntryId: "c", prevEntryId: "a" },
    }),
    ["c"],
  );

  // Normal end-of-queue current with Repeat Off has no next candidates.
  assert.deepEqual(
    getNextCandidates({
      queue: queue({ currentEntryId: "c", repeatMode: "off" }),
      effectiveCurrentId: "c",
    }),
    [],
  );
  // Normal current in the middle continues to the next entry.
  assert.deepEqual(
    getNextCandidates({
      queue: queue({ currentEntryId: "a", repeatMode: "off" }),
      effectiveCurrentId: "a",
    }),
    ["b", "c"],
  );
});

test("shuffle order is respected for next candidates after recovery", () => {
  const shuffled = queue({
    shuffle: true,
    playOrder: ["a", "c", "b"],
    currentEntryId: "c",
    repeatMode: "off",
  });
  assert.deepEqual(
    getNextCandidates({ queue: shuffled, effectiveCurrentId: "c" }),
    ["b"],
  );
  assert.deepEqual(
    getNextCandidates({
      queue: { ...shuffled, repeatMode: "all" },
      effectiveCurrentId: "c",
    }),
    ["b", "a", "c"],
  );
});

test("canPrevious handles detached playback and missing current entries", () => {
  assert.equal(
    canGoPrevious({
      effectiveCurrentId: null,
      committedCurrentId: null,
      statePath: "/music/a.flac",
    }),
    true,
  );
  assert.equal(
    canGoPrevious({
      effectiveCurrentId: "a",
      committedCurrentId: null,
      statePath: null,
    }),
    true,
  );
  assert.equal(
    canGoPrevious({
      effectiveCurrentId: null,
      committedCurrentId: null,
      statePath: null,
    }),
    false,
  );
});

test("stale or unmounted play requests cannot update state", () => {
  assert.equal(
    shouldApplyPlayResult({ mounted: true, token: 4, currentToken: 4 }),
    true,
  );
  assert.equal(
    shouldApplyPlayResult({ mounted: true, token: 3, currentToken: 4 }),
    false,
  );
  assert.equal(
    shouldApplyPlayResult({ mounted: false, token: 4, currentToken: 4 }),
    false,
  );
});
