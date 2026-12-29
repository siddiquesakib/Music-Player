import test from "node:test";
import assert from "node:assert/strict";
import { createListenerGroup } from "../src/listenerRegistry.js";

function createMockListen() {
  const calls = [];
  const listen = (eventName, callback) =>
    new Promise((resolve) => {
      const call = {
        eventName,
        callback,
        unlistenCount: 0,
        resolve() {
          resolve(() => {
            call.unlistenCount += 1;
          });
        },
      };
      calls.push(call);
    });
  return { listen, calls };
}

test("independent listeners register concurrently before any resolves", async () => {
  const mock = createMockListen();
  const received = [];
  const group = createListenerGroup({ listen: mock.listen });

  const ready = group.registerAll({
    "player://state": (payload) => received.push(["state", payload]),
    "player://error": (payload) => received.push(["error", payload]),
    "player://track-ended": (payload) => received.push(["ended", payload]),
  });

  // Every listen() call starts immediately rather than waiting sequentially.
  assert.deepEqual(
    mock.calls.map((call) => call.eventName),
    ["player://state", "player://error", "player://track-ended"],
  );

  // Resolve out of order.
  mock.calls[2].resolve();
  mock.calls[0].resolve();
  mock.calls[1].resolve();
  await ready;

  for (const call of mock.calls) {
    call.callback({ payload: { name: call.eventName } });
  }
  assert.deepEqual(received, [
    ["state", { name: "player://state" }],
    ["error", { name: "player://error" }],
    ["ended", { name: "player://track-ended" }],
  ]);
  assert.equal(group.size, 3);

  group.stop();
  assert.equal(group.stopped, true);
  assert.ok(mock.calls.every((call) => call.unlistenCount === 1));
  // Events after stop are ignored.
  received.length = 0;
  mock.calls[0].callback({ payload: { name: "after-stop" } });
  assert.equal(received.length, 0);
});

test("unmount during async registration releases late listeners and ignores events", async () => {
  const mock = createMockListen();
  let handled = 0;
  const group = createListenerGroup({ listen: mock.listen });
  const ready = group.registerAll({
    "player://error": () => {
      handled += 1;
    },
    "player://state": () => {
      handled += 1;
    },
  });

  // Component unmounts before listen promises resolve.
  group.stop();
  mock.calls[0].resolve();
  mock.calls[1].resolve();
  await ready;

  assert.equal(group.size, 0);
  assert.ok(mock.calls.every((call) => call.unlistenCount === 1));
  mock.calls.forEach((call) => call.callback({ payload: {} }));
  assert.equal(handled, 0);

  // Adding after stop is a no-op.
  const afterStop = await group.add("player://position", () => {});
  assert.equal(afterStop, null);
  assert.equal(mock.calls.length, 2);
});

test("registration failure cleans up previously registered listeners", async () => {
  let firstUnlisten = 0;
  let failSecond = true;
  const listen = (eventName) => {
    if (eventName === "second" && failSecond) {
      failSecond = false;
      return Promise.reject(new Error("registration failed"));
    }
    return Promise.resolve(() => {
      firstUnlisten += 1;
    });
  };
  const group = createListenerGroup({ listen });
  await assert.rejects(
    group.registerAll({ first: () => {}, second: () => {} }),
    /registration failed/,
  );
  assert.equal(group.stopped, true);
  assert.equal(firstUnlisten, 1);
});

test("remount simulation does not leave duplicate active listeners", async () => {
  const mock = createMockListen();
  const active = [];
  const firstGroup = createListenerGroup({ listen: mock.listen });
  const firstReady = firstGroup.registerAll({
    "player://state": () => active.push("first"),
  });
  // Unmount first group before its listener resolves.
  firstGroup.stop();
  const secondGroup = createListenerGroup({ listen: mock.listen });
  const secondReady = secondGroup.registerAll({
    "player://state": () => active.push("second"),
  });
  mock.calls[0].resolve();
  mock.calls[1].resolve();
  await Promise.all([firstReady, secondReady]);

  assert.equal(mock.calls[0].unlistenCount, 1);
  assert.equal(mock.calls[1].unlistenCount, 0);
  // Deliver the same event to both callbacks: only the active group handles it.
  mock.calls[0].callback({ payload: {} });
  mock.calls[1].callback({ payload: {} });
  assert.deepEqual(active, ["second"]);
  secondGroup.stop();
  assert.equal(mock.calls[1].unlistenCount, 1);
});
