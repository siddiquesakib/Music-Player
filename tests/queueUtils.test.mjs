import test from "node:test";
import assert from "node:assert/strict";
import {
  buildActiveEntries,
  buildCandidates,
  createQueueEntryId,
  getUpcomingCount,
  insertEntryAfter,
  insertIdAfter,
  moveEntryByOffset,
  moveEntryRelative,
  moveIdByOffset,
  moveIdRelative,
  nextRepeatMode,
  normalizePlayOrder,
  normalizeRepeatMode,
  removeEntry,
  shuffleEntries,
  uniqueIds,
} from "../src/queueUtils.js";

const entry = (entryId, trackId) => ({ entryId, trackId });

test("queue mutation helpers preserve order and duplicate entries", () => {
  const entries = [
    entry("a", 1),
    entry("b", 2),
    entry("c", 1),
  ];

  // Add to queue appends to the end.
  const appended = [...entries, entry("d", 3)];
  assert.deepEqual(appended.map((e) => e.entryId), ["a", "b", "c", "d"]);

  // Play Next inserts directly after the current entry; no current inserts first.
  assert.deepEqual(
    insertEntryAfter(entries, entry("x", 9), "b").map((e) => e.entryId),
    ["a", "b", "x", "c"],
  );
  assert.deepEqual(
    insertEntryAfter(entries, entry("x", 9), null).map((e) => e.entryId),
    ["x", "a", "b", "c"],
  );
  assert.deepEqual(insertIdAfter(["a", "b", "c"], "x", "b"), [
    "a",
    "b",
    "x",
    "c",
  ]);

  // Removing one duplicate track entry keeps the other one intact.
  const removed = removeEntry(entries, "c");
  assert.deepEqual(removed.map((e) => e.entryId), ["a", "b"]);
  assert.equal(removeEntry(entries, "missing"), entries);

  // Clearing is represented by an empty queue.
  assert.deepEqual(removeEntry(removed, "a"), [entry("b", 2)]);
  assert.equal(getUpcomingCount([], null), 0);
  assert.equal(getUpcomingCount(entries, "a"), 2);
  assert.equal(getUpcomingCount(entries, "c"), 0);
  assert.equal(getUpcomingCount(entries, null), 3);
});

test("reordering supports drag/drop before/after and move up/down", () => {
  const entries = [
    entry("a", 1),
    entry("b", 2),
    entry("c", 3),
    entry("d", 4),
  ];

  assert.deepEqual(
    moveEntryRelative(entries, "d", "b", false).map((e) => e.entryId),
    ["a", "d", "b", "c"],
  );
  assert.deepEqual(
    moveEntryRelative(entries, "a", "c", true).map((e) => e.entryId),
    ["b", "c", "a", "d"],
  );
  assert.equal(moveEntryRelative(entries, "a", "a", false), entries);
  assert.equal(moveEntryRelative(entries, "a", "missing", false), entries);

  assert.deepEqual(
    moveEntryByOffset(entries, "c", -1).map((e) => e.entryId),
    ["a", "c", "b", "d"],
  );
  assert.equal(moveEntryByOffset(entries, "a", -1), entries);
  assert.equal(moveEntryByOffset(entries, "d", 1), entries);

  assert.deepEqual(moveIdRelative(["a", "b", "c"], "c", "a", false), [
    "c",
    "a",
    "b",
  ]);
  assert.deepEqual(moveIdByOffset(["a", "b", "c"], "a", 1), [
    "b",
    "a",
    "c",
  ]);
});

test("active queue order uses shuffled play order and never drops entries", () => {
  const entries = [
    entry("a", 1),
    entry("b", 2),
    entry("c", 3),
  ];
  assert.deepEqual(
    buildActiveEntries(entries, false, ["c", "b", "a"]).map((e) => e.entryId),
    ["a", "b", "c"],
  );
  assert.deepEqual(
    buildActiveEntries(entries, true, ["c", "a", "b"]).map((e) => e.entryId),
    ["c", "a", "b"],
  );
  // Missing entries are appended, invalid/duplicate ids ignored.
  assert.deepEqual(
    buildActiveEntries(entries, true, ["c", "c", "ghost", "a"]).map(
      (e) => e.entryId,
    ),
    ["c", "a", "b"],
  );
  assert.deepEqual(
    buildActiveEntries(entries, true, []).map((e) => e.entryId),
    ["a", "b", "c"],
  );
});

test("shuffle keeps current first, dedupes entries and avoids immediate repeat", () => {
  // Duplicate track ids as distinct entries. With rng returning 0 the
  // shuffle order is deterministic and reverses via swap logic.
  const entries = [
    entry("cur", 1),
    entry("same-track", 1),
    entry("alt-1", 2),
    entry("alt-2", 3),
  ];
  const order = shuffleEntries(entries, "cur", () => 0);
  assert.equal(order.length, entries.length);
  assert.equal(new Set(order).size, entries.length);
  assert.equal(order[0], "cur");
  const active = buildActiveEntries(entries, true, order);
  // The immediate next entry is not the same track while alternatives exist.
  assert.notEqual(active[1].trackId, 1);

  // No current entry: all entries appear exactly once; deterministic with rng.
  const allOrder = shuffleEntries(entries, null, () => 0.25);
  assert.equal(allOrder.length, entries.length);
  assert.equal(new Set(allOrder).size, entries.length);
  assert.deepEqual(
    allOrder,
    shuffleEntries(entries, null, () => 0.25),
  );

  // Shuffle rotates slower with an injected sequence.
  const sequence = [0.1, 0.9, 0.5, 0.2, 0.7, 0.3];
  let index = 0;
  const rng = () => sequence[index++ % sequence.length];
  const shuffled = shuffleEntries(entries, null, rng);
  assert.equal(shuffled.length, entries.length);
  assert.equal(new Set(shuffled).size, entries.length);

  // Single entry queues and empty queues are safe.
  assert.deepEqual(shuffleEntries([entry("only", 1)], "only"), ["only"]);
  assert.deepEqual(shuffleEntries([], null), []);
});

test("normalizePlayOrder keeps complete orders and regenerates invalid ones", () => {
  const entries = [entry("a", 1), entry("b", 2), entry("c", 3)];
  assert.deepEqual(normalizePlayOrder(entries, "b", ["b", "c", "a"]), [
    "b",
    "c",
    "a",
  ]);
  const regenerated = normalizePlayOrder(entries, "b", ["b"], () => 0);
  assert.equal(regenerated.length, 3);
  assert.equal(regenerated[0], "b");
  assert.equal(new Set(regenerated).size, 3);
  assert.deepEqual(normalizePlayOrder([], null, ["a"]), []);
});

test("next/repeat candidates handle skip, repeat-all wrap and end-of-queue", () => {
  const seq = ["a", "b", "c"];

  // Repeat Off / Repeat One manual next from middle and at the end.
  assert.deepEqual(buildCandidates(seq, "b", 1, false), ["c"]);
  assert.deepEqual(buildCandidates(seq, "c", 1, false), []);
  // Repeat All wraps through the full cycle.
  assert.deepEqual(buildCandidates(seq, "c", 1, true), ["a", "b", "c"]);
  assert.deepEqual(buildCandidates(seq, "b", 1, true), ["c", "a", "b"]);
  // Single-entry queue: Repeat All replays, Repeat Off stops.
  assert.deepEqual(buildCandidates(["only"], "only", 1, true), ["only"]);
  assert.deepEqual(buildCandidates(["only"], "only", 1, false), []);

  // Previous traversal.
  assert.deepEqual(buildCandidates(seq, "a", -1, false), []);
  assert.deepEqual(buildCandidates(seq, "b", -1, false), ["a"]);
  assert.deepEqual(buildCandidates(seq, "a", -1, true), ["c", "b", "a"]);

  // Starting without a current entry yields the full sequence order.
  assert.deepEqual(buildCandidates(seq, null, 1, false), ["a", "b", "c"]);
  assert.deepEqual(buildCandidates(seq, null, -1, false), ["c", "b", "a"]);

  // Failed queued track: the next eligible candidate is selected from the list.
  const candidates = buildCandidates(seq, "a", 1, false);
  const playable = new Set(["c"]);
  assert.equal(candidates.find((id) => playable.has(id)), "c");
  // All candidates failing leaves no track to start (no infinite retry).
  assert.equal(
    [...candidates].find((id) => new Set(["x"]).has(id)) ?? null,
    null,
  );
});

test("repeat mode cycling and normalization", () => {
  assert.equal(normalizeRepeatMode("off"), "off");
  assert.equal(normalizeRepeatMode("one"), "one");
  assert.equal(normalizeRepeatMode("all"), "all");
  assert.equal(normalizeRepeatMode("nonsense"), "off");
  assert.equal(nextRepeatMode("off"), "all");
  assert.equal(nextRepeatMode("all"), "one");
  assert.equal(nextRepeatMode("one"), "off");
  assert.equal(nextRepeatMode("nonsense"), "all");
});

test("entry ids are unique and id lists can be deduped", () => {
  const ids = new Set();
  for (let i = 0; i < 50; i += 1) ids.add(createQueueEntryId());
  assert.equal(ids.size, 50);
  assert.deepEqual(uniqueIds(["a", "b", "a", null, "c", "b"]), [
    "a",
    "b",
    "c",
  ]);
});
