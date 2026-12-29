/**
 * Serialized, debounced queue persistence with monotonic revisions and safe
 * restore-failure handling. Pure module so it can be tested under Node.
 */

export function buildQueueSnapshot(source = {}) {
  const rawEntries = Array.isArray(source?.entries) ? source.entries : [];
  const entries = [];
  const seen = new Set();
  for (const item of rawEntries) {
    if (!item || typeof item.entryId !== "string") continue;
    const entryId = item.entryId.trim();
    if (!entryId || seen.has(entryId)) continue;
    const trackId = Number(item.trackId);
    if (!Number.isFinite(trackId)) continue;
    seen.add(entryId);
    entries.push({ entryId, trackId });
  }
  const repeatMode =
    source?.repeatMode === "one" || source?.repeatMode === "all"
      ? source.repeatMode
      : "off";
  const currentEntryId =
    typeof source?.currentEntryId === "string" &&
    entries.some((entry) => entry.entryId === source.currentEntryId)
      ? source.currentEntryId
      : null;
  const playOrder = Array.isArray(source?.playOrder)
    ? source.playOrder.filter((id) => typeof id === "string")
    : [];
  return {
    entries,
    currentEntryId,
    shuffle: Boolean(source?.shuffle),
    repeatMode,
    playOrder,
  };
}

export function serializeQueueSnapshot(snapshot) {
  return JSON.stringify(snapshot);
}

export function createQueuePersistence({
  save,
  debounceMs = 200,
  maxRetryAttempts = 3,
  retryBaseMs = 400,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
  onError = null,
} = {}) {
  if (typeof save !== "function") {
    throw new TypeError("queue persistence requires a save function");
  }

  let enabled = false;
  let disposed = false;
  let revision = 0;
  let persistedSnapshot = null;
  let persistedKey = null;
  let pendingSnapshot = null;
  let pendingKey = null;
  let timer = null;
  let retryAttempts = 0;
  let inFlightPromise = null;
  let generation = 0;

  function clearTimerHandle() {
    if (timer != null) {
      clearTimer(timer);
      timer = null;
    }
  }

  function schedule(delayMs) {
    clearTimerHandle();
    if (!enabled || disposed || inFlightPromise) return;
    timer = setTimer(() => {
      timer = null;
      if (!enabled || disposed || inFlightPromise) return;
      void drain();
    }, Math.max(0, delayMs));
  }

  function drain() {
    if (inFlightPromise) return inFlightPromise;
    if (!enabled || disposed) return Promise.resolve();
    clearTimerHandle();
    const drainGeneration = generation;

    const promise = (async () => {
      let retryDelay = null;
      try {
        while (
          enabled &&
          !disposed &&
          drainGeneration === generation &&
          pendingSnapshot
        ) {
          const snapshot = pendingSnapshot;
          const key = serializeQueueSnapshot(snapshot);
          if (key === persistedKey) {
            pendingSnapshot = null;
            pendingKey = null;
            break;
          }
          revision += 1;
          const sentRevision = revision;
          const payload = { ...snapshot, revision: sentRevision };
          try {
            await save(payload);
          } catch (error) {
            if (disposed || drainGeneration !== generation) break;
            retryAttempts += 1;
            if (retryAttempts <= maxRetryAttempts) {
              retryDelay = retryBaseMs * 2 ** (retryAttempts - 1);
            } else {
              retryAttempts = 0;
              if (typeof onError === "function") onError(error);
            }
            break;
          }
          if (disposed || drainGeneration !== generation) break;
          persistedSnapshot = snapshot;
          persistedKey = key;
          retryAttempts = 0;
          if (pendingKey === key) {
            pendingSnapshot = null;
            pendingKey = null;
          }
          // If a newer snapshot arrived while this save was in flight, the
          // loop sends it now, serially, with the next revision.
        }
      } finally {
        if (drainGeneration === generation) {
          inFlightPromise = null;
          if (retryDelay != null && enabled && !disposed && pendingSnapshot) {
            schedule(retryDelay);
          }
        }
      }
    })();

    inFlightPromise = promise;
    return promise;
  }

  function markRestored({ revision: storedRevision = 0, snapshot } = {}) {
    disposed = false;
    enabled = true;
    generation += 1;
    clearTimerHandle();
    pendingSnapshot = null;
    pendingKey = null;
    retryAttempts = 0;
    inFlightPromise = null;
    revision = Number.isFinite(Number(storedRevision))
      ? Math.max(0, Number(storedRevision))
      : 0;
    const normalized = buildQueueSnapshot(
      snapshot ?? {
        entries: [],
        currentEntryId: null,
        shuffle: false,
        repeatMode: "off",
        playOrder: [],
      },
    );
    persistedSnapshot = normalized;
    persistedKey = serializeQueueSnapshot(normalized);
    return normalized;
  }

  function disable() {
    enabled = false;
    pendingSnapshot = null;
    pendingKey = null;
    retryAttempts = 0;
    generation += 1;
    inFlightPromise = null;
    clearTimerHandle();
  }

  function markDirty(source) {
    if (!enabled || disposed) return false;
    const normalized = buildQueueSnapshot(source);
    const key = serializeQueueSnapshot(normalized);

    if (!inFlightPromise && key === persistedKey) {
      pendingSnapshot = null;
      pendingKey = null;
      retryAttempts = 0;
      clearTimerHandle();
      return false;
    }
    if (pendingKey === key && !inFlightPromise) {
      if (!timer) schedule(debounceMs);
      return false;
    }

    pendingSnapshot = normalized;
    pendingKey = key;
    retryAttempts = 0;
    if (!inFlightPromise) {
      schedule(debounceMs);
    }
    return true;
  }

  function flush() {
    clearTimerHandle();
    if (!enabled || disposed) return Promise.resolve();
    if (inFlightPromise) return inFlightPromise;
    if (!pendingSnapshot) return Promise.resolve();
    return drain();
  }

  function dispose() {
    disposed = true;
    enabled = false;
    generation += 1;
    inFlightPromise = null;
    pendingSnapshot = null;
    pendingKey = null;
    retryAttempts = 0;
    clearTimerHandle();
  }

  return {
    markRestored,
    disable,
    markDirty,
    flush,
    dispose,
    isEnabled: () => enabled && !disposed,
    isDirty: () => Boolean(pendingSnapshot && pendingKey !== persistedKey),
    isInFlight: () => inFlightPromise != null,
    getRevision: () => revision,
    getPersistedSnapshot: () => persistedSnapshot,
  };
}
