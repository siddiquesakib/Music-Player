import test from "node:test";
import assert from "node:assert/strict";
import {
  buildQueueSnapshot,
  createQueuePersistence,
} from "../src/queuePersistence.js";

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeQueue(count, prefix = "e") {
  const entries = Array.from({ length: count }, (_, index) => ({
    entryId: `${prefix}-${index}`,
    trackId: (index % 7) + 1,
  }));
  return {
    entries,
    currentEntryId: entries[Math.floor(entries.length / 2)]?.entryId ?? null,
    shuffle: true,
    repeatMode: "all",
    playOrder: entries.map((entry) => entry.entryId).reverse(),
  };
}

test("failed restore / disabled persistence never triggers destructive save", async () => {
  const saves = [];
  const persistence = createQueuePersistence({
    save: async (state) => {
      saves.push(state);
    },
    debounceMs: 0,
  });

  // Before restoration succeeds, dirty state is ignored completely.
  assert.equal(persistence.markDirty(makeQueue(3)), false);
  assert.equal(persistence.isEnabled(), false);
  await persistence.flush();
  assert.equal(saves.length, 0);

  // A failed restore disables persistence; no empty queue is saved over the
  // previously persisted queue state.
  persistence.disable();
  assert.equal(persistence.markDirty({ entries: [] }), false);
  await persistence.flush();
  assert.equal(saves.length, 0);

  // Only after a successful restore (and only for a differing queue) do saves
  // begin, with revision = stored revision + 1.
  persistence.markRestored({ revision: 4, snapshot: makeQueue(2) });
  assert.equal(persistence.markDirty(makeQueue(2)), false);
  await persistence.flush();
  assert.equal(saves.length, 0);
  assert.equal(persistence.markDirty(makeQueue(3)), true);
  await persistence.flush();
  assert.equal(saves.length, 1);
  assert.equal(saves[0].revision, 5);
  assert.equal(saves[0].entries.length, 3);
});

test("queue saves are serialized with increasing revisions and latest snapshot wins", async () => {
  const calls = [];
  const first = deferred();
  const second = deferred();
  const persistence = createQueuePersistence({
    save: (state) => {
      calls.push({ state, deferred: calls.length === 0 ? first : second });
      return calls.length === 1 ? first.promise : second.promise;
    },
    debounceMs: 0,
  });

  const restored = makeQueue(2, "base");
  persistence.markRestored({ revision: 10, snapshot: restored });

  const snapshotA = makeQueue(3, "a");
  const snapshotB = makeQueue(4, "b");
  persistence.markDirty(snapshotA);
  const flushPromise = persistence.flush();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].state.revision, 11);
  assert.equal(calls[0].state.entries[0].entryId, "a-0");

  // A newer queue state arrives while the first save is still in flight. It
  // must not start a concurrent save.
  persistence.markDirty(snapshotB);
  await Promise.resolve();
  assert.equal(calls.length, 1);

  first.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(calls.length, 2);
  assert.equal(calls[1].state.revision, 12);
  assert.equal(calls[1].state.entries[0].entryId, "b-0");
  assert.equal(calls[1].state.entries.length, 4);

  second.resolve();
  await flushPromise;

  assert.equal(persistence.getPersistedSnapshot().entries[0].entryId, "b-0");
  assert.equal(persistence.getPersistedSnapshot().entries.length, 4);
  assert.equal(persistence.getRevision(), 12);
  assert.equal(persistence.isDirty(), false);

  // The latest snapshot was hydrated with correct ordering for replay.
  assert.deepEqual(
    calls[1].state.playOrder,
    snapshotB.playOrder,
  );
});

test("temporary save failure keeps dirty state and retries with a bounded budget", async () => {
  const timers = [];
  let attempts = 0;
  let errorCount = 0;
  const persistence = createQueuePersistence({
    save: async () => {
      attempts += 1;
      throw new Error("temporary database error");
    },
    debounceMs: 0,
    maxRetryAttempts: 2,
    retryBaseMs: 100,
    setTimer: (fn, delay) => {
      const timer = { fn, delay, cleared: false };
      timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      if (timer) timer.cleared = true;
    },
    onError: () => {
      errorCount += 1;
    },
  });

  persistence.markRestored({ revision: 1, snapshot: makeQueue(2) });
  const desired = makeQueue(3);
  persistence.markDirty(desired);
  await persistence.flush();
  assert.equal(attempts, 1);
  assert.equal(persistence.isDirty(), true);
  assert.equal(persistence.getPersistedSnapshot().entries.length, 2);

  // First retry timer scheduled with base backoff.
  const activeTimers = () => timers.filter((timer) => !timer.cleared);
  assert.equal(activeTimers().length, 1);
  assert.equal(activeTimers()[0].delay, 100);
  activeTimers()[0].cleared = true;
  timers[timers.length - 1].fn();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(attempts, 2);

  // Second retry scheduled with doubled backoff.
  assert.equal(activeTimers().length, 1);
  assert.equal(activeTimers()[0].delay, 200);
  activeTimers()[0].cleared = true;
  timers[timers.length - 1].fn();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(attempts, 3);
  assert.equal(errorCount, 1);
  assert.equal(persistence.isDirty(), true);
  // No unbounded retry timer once the retry budget is exhausted.
  assert.equal(activeTimers().length, 0);

  // A subsequent explicit flush can still retry without losing the snapshot.
  await persistence.flush();
  assert.equal(attempts, 4);
  assert.equal(persistence.isDirty(), true);
});

test("large queue snapshots preserve order and debounce into one serialized save", async () => {
  const saves = [];
  const timers = [];
  const persistence = createQueuePersistence({
    save: async (state) => {
      saves.push(state);
    },
    debounceMs: 150,
    setTimer: (fn, delay) => {
      const timer = { fn, delay, cleared: false };
      timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      if (timer) timer.cleared = true;
    },
  });

  const initial = buildQueueSnapshot(makeQueue(1000, "initial"));
  persistence.markRestored({ revision: 0, snapshot: initial });

  // Rapid drag/reorder updates debounce instead of saving every intermediate
  // full queue.
  for (let index = 0; index < 5; index += 1) {
    persistence.markDirty(makeQueue(1000, `update-${index}`));
  }
  assert.equal(timers.length, 5);
  assert.equal(timers.filter((timer) => !timer.cleared).length, 1);
  assert.equal(saves.length, 0);

  // Fire the latest debounce timer.
  timers[timers.length - 1].fn();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(saves.length, 1);
  assert.equal(saves[0].revision, 1);
  assert.equal(saves[0].entries.length, 1000);
  assert.equal(saves[0].entries[0].entryId, "update-4-0");
  assert.equal(saves[0].entries[999].entryId, "update-4-999");
  assert.equal(saves[0].playOrder[0], "update-4-999");
  assert.equal(saves[0].currentEntryId, "update-4-500");
});

test("dispose prevents delayed save responses from scheduling more work", async () => {
  const pending = deferred();
  let calls = 0;
  const timers = [];
  const persistence = createQueuePersistence({
    save: () => {
      calls += 1;
      return pending.promise;
    },
    debounceMs: 0,
    setTimer: (fn, delay) => {
      const timer = { fn, delay, cleared: false };
      timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      if (timer) timer.cleared = true;
    },
  });
  persistence.markRestored({ revision: 0, snapshot: makeQueue(2) });
  persistence.markDirty(makeQueue(3, "first"));
  const inFlight = persistence.flush();
  persistence.markDirty(makeQueue(4, "second"));
  persistence.dispose();
  pending.resolve();
  await inFlight;
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(calls, 1);
  assert.equal(timers.filter((timer) => !timer.cleared).length, 0);
  assert.equal(persistence.isEnabled(), false);
});
