import test from "node:test";
import assert from "node:assert/strict";
import {
  errorDedupKey,
  isDeviceError,
  isStalePlaybackError,
  isTrackError,
  normalizeAudioError,
} from "../src/playbackErrors.js";
import {
  buildErrorCandidates,
  createErrorDeduper,
  createTraversalGuard,
  runCandidateTraversal,
  selectRetryEntry,
} from "../src/playbackRecovery.js";

const entries = [
  { entryId: "a", trackId: 1 },
  { entryId: "b", trackId: 2 },
  { entryId: "c", trackId: 3 },
];
const trackFor = (entryId) => ({ id: entryId.charCodeAt(0), title: entryId });

test("corrupt-track error skips to the next eligible track", async () => {
  const attempted = [];
  const skipped = [];
  const result = await runCandidateTraversal({
    candidates: ["a", "b", "c"],
    attempt: async (entryId) => {
      attempted.push(entryId);
      if (entryId === "a") {
        return {
          ok: false,
          error: "The audio file appears to be corrupted.",
          audioError: normalizeAudioError({
            kind: "corrupt_file",
            message: "The audio file appears to be corrupted.",
            playbackId: 4,
            stateRevision: 8,
          }),
          entry: entries[0],
          track: trackFor("a"),
        };
      }
      return { ok: true, entry: entries[1], track: trackFor("b") };
    },
    onTrackFailure: (failure, entryId) => {
      skipped.push({ entryId, kind: failure.audioError.kind });
    },
  });

  assert.equal(result.ok, true);
  assert.equal(result.entryId, "b");
  assert.deepEqual(attempted, ["a", "b"]);
  assert.deepEqual(skipped, [{ entryId: "a", kind: "corrupt_file" }]);
  assert.equal(result.attempts, 2);
});

test("device error does not skip the entire queue", async () => {
  const attempted = [];
  const skipped = [];
  const deviceKinds = [
    "output_device_unavailable",
    "output_stream_failed",
    "output_format_unsupported",
    "audio_stalled",
    "engine_error",
  ];
  for (const kind of deviceKinds) {
    attempted.length = 0;
    skipped.length = 0;
    const result = await runCandidateTraversal({
      candidates: ["a", "b", "c"],
      attempt: async (entryId) => {
        attempted.push(entryId);
        return {
          ok: false,
          error: "device failure",
          audioError: normalizeAudioError({
            kind,
            message: "device failure",
            playbackId: 2,
            stateRevision: 5,
          }),
          entry: entries[0],
          track: trackFor("a"),
        };
      },
      onTrackFailure: (_failure, entryId) => skipped.push(entryId),
    });

    assert.equal(result.deviceError, true, kind);
    assert.equal(result.ok, false, kind);
    assert.equal(result.errorKind, undefined, kind);
    assert.deepEqual(attempted, ["a"], kind);
    assert.deepEqual(skipped, [], kind);
    assert.equal(isDeviceError(result.audioError), true, kind);
    assert.equal(isTrackError(result.audioError), false, kind);
  }
});

test("stale playback errors are ignored", () => {
  const oldError = normalizeAudioError({
    kind: "output_stream_failed",
    message: "stream failed",
    playbackId: 3,
    stateRevision: 7,
  });

  // Current active session is newer.
  assert.equal(
    isStalePlaybackError(oldError, {
      currentPlaybackId: 4,
      currentStateRevision: 9,
      lastActivePlaybackId: 4,
    }),
    true,
  );
  // Same session but an older state revision.
  assert.equal(
    isStalePlaybackError(oldError, {
      currentPlaybackId: 3,
      currentStateRevision: 8,
      lastActivePlaybackId: 3,
    }),
    true,
  );
  // Current session error is not stale.
  assert.equal(
    isStalePlaybackError(oldError, {
      currentPlaybackId: 3,
      currentStateRevision: 7,
      lastActivePlaybackId: 3,
    }),
    false,
  );
  // Engine aborted to stopped playbackId 0 at the same revision: the error
  // matching the last active session must still be accepted.
  assert.equal(
    isStalePlaybackError(
      { ...oldError, stateRevision: 8 },
      {
        currentPlaybackId: 0,
        currentStateRevision: 8,
        lastActivePlaybackId: 3,
      },
    ),
    false,
  );
  // After a newer track started, the same old error is stale even if stopped.
  assert.equal(
    isStalePlaybackError(
      { ...oldError, playbackId: 2 },
      {
        currentPlaybackId: 3,
        currentStateRevision: 10,
        lastActivePlaybackId: 3,
      },
    ),
    true,
  );
});

test("duplicate errors do not create duplicate toasts or transitions", async () => {
  const deduper = createErrorDeduper();
  const error = normalizeAudioError({
    kind: "corrupt_file",
    message: "corrupted",
    playbackId: 2,
    stateRevision: 5,
  });
  const key = `event:${errorDedupKey(error)}`;
  assert.equal(deduper.shouldHandle(error, { dedupeKey: key }), true);
  assert.equal(deduper.shouldHandle(error, { dedupeKey: key }), false);
  assert.equal(deduper.size(), 1);

  // Duplicate candidate entry IDs are attempted only once.
  const attempted = [];
  const result = await runCandidateTraversal({
    candidates: ["a", "a", "b"],
    attempt: async (entryId) => {
      attempted.push(entryId);
      if (entryId === "a") {
        return {
          ok: false,
          error: "corrupted",
          audioError: error,
          entry: entries[0],
          track: trackFor("a"),
        };
      }
      return { ok: true, entry: entries[1], track: trackFor("b") };
    },
  });
  assert.equal(result.ok, true);
  assert.deepEqual(attempted, ["a", "b"]);
  assert.equal(result.attempts, 2);

  deduper.reset();
  assert.equal(deduper.shouldHandle(error, { dedupeKey: key }), true);
});

test("failed-track traversal is bounded to one complete pass", async () => {
  const attempted = [];
  const result = await runCandidateTraversal({
    candidates: ["a", "b", "c", "a", "b"],
    failedEntryIds: ["b"],
    attempt: async (entryId) => {
      attempted.push(entryId);
      return {
        ok: false,
        error: "unsupported format",
        audioError: { kind: "unsupported_format", message: "unsupported" },
        entry: entries.find((entry) => entry.entryId === entryId),
        track: trackFor(entryId),
      };
    },
  });
  assert.equal(result.ok, false);
  assert.equal(result.trackError, true);
  assert.equal(result.exhausted, true);
  assert.deepEqual(attempted, ["a", "c"]);
  assert.equal(result.attempts, 2);

  const guard = createTraversalGuard(["a", "b", "a", "b"], {
    failedEntryIds: ["b"],
  });
  assert.deepEqual(guard.candidates, ["a"]);
  assert.equal(guard.maxAttempts, 1);
  assert.equal(guard.start("a"), true);
  assert.equal(guard.start("a"), false);
  assert.equal(guard.start("b"), false);
  assert.equal(guard.isExhausted(), true);
});

test("retry selection never destroys queue contents", () => {
  const snapshot = entries.map((entry) => ({ ...entry }));
  const queueBefore = JSON.stringify(entries);

  assert.equal(selectRetryEntry(entries, "c", "a"), "a");
  assert.equal(selectRetryEntry(entries, "c", "missing"), "c");
  assert.equal(selectRetryEntry(entries, "missing", null), "a");
  assert.equal(selectRetryEntry([], "a", "a"), null);

  // The retry helper is pure: queue entries and their order are untouched.
  assert.equal(JSON.stringify(entries), queueBefore);
  assert.deepEqual(entries, snapshot);
});

test("repeat and shuffle remain functional after error recovery", () => {
  const shuffledOrder = ["b", "c", "a"];
  const activeIds = ["b", "c", "a"];

  // Corrupt entry "b" is skipped; next candidate follows shuffled order.
  assert.deepEqual(
    buildErrorCandidates({
      entries,
      shuffle: true,
      playOrder: shuffledOrder,
      currentEntryId: "b",
      repeatMode: "all",
      excludeEntryIds: ["b"],
    }),
    ["c", "a"],
  );

  // Repeat One does not wrap back to the failed track.
  assert.deepEqual(
    buildErrorCandidates({
      entries,
      shuffle: true,
      playOrder: shuffledOrder,
      currentEntryId: "b",
      repeatMode: "one",
      excludeEntryIds: ["b"],
    }),
    ["c", "a"],
  );

  // Repeat Off stops at the end of the active order; no wrap.
  assert.deepEqual(
    buildErrorCandidates({
      entries,
      shuffle: false,
      currentEntryId: "c",
      repeatMode: "off",
      excludeEntryIds: ["c"],
    }),
    [],
  );
  // Repeat All wraps once through the remaining eligible entries.
  assert.deepEqual(
    buildErrorCandidates({
      entries,
      shuffle: false,
      currentEntryId: "c",
      repeatMode: "all",
      excludeEntryIds: ["c"],
    }),
    ["a", "b"],
  );

  assert.deepEqual(activeIds, ["b", "c", "a"]);
});
