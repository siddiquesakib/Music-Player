/**
 * Small concurrency-safe listener registry for Tauri event subscriptions.
 * Pure module (listen function is injected) so it can be tested under Node.
 */

export function releaseListener(unlisten) {
  try {
    const result = unlisten();
    if (result && typeof result.catch === "function") {
      result.catch(() => {});
    }
  } catch {
    // Listener cleanup during teardown must never surface an unhandled error.
  }
}

export function createListenerGroup({
  listen,
  isDisposed = () => false,
} = {}) {
  if (typeof listen !== "function") {
    throw new TypeError("listener group requires a listen function");
  }
  let stopped = false;
  const unlisteners = [];

  function stop() {
    stopped = true;
    for (const unlisten of unlisteners.splice(0)) {
      releaseListener(unlisten);
    }
  }

  function add(eventName, handler) {
    if (stopped || isDisposed()) return Promise.resolve(null);
    let listenPromise;
    try {
      listenPromise = Promise.resolve(
        listen(eventName, (event) => {
          if (!stopped && !isDisposed()) handler(event.payload);
        }),
      );
    } catch (error) {
      return Promise.reject(error);
    }
    return listenPromise.then((unlisten) => {
      if (stopped || isDisposed()) {
        releaseListener(unlisten);
        return null;
      }
      unlisteners.push(unlisten);
      return unlisten;
    });
  }

  async function registerAll(handlers) {
    const entries = Object.entries(handlers || {});
    try {
      await Promise.all(
        entries.map(([eventName, handler]) => add(eventName, handler)),
      );
    } catch (error) {
      stop();
      throw error;
    }
  }

  return {
    add,
    registerAll,
    stop,
    get size() {
      return unlisteners.length;
    },
    get stopped() {
      return stopped;
    },
  };
}
