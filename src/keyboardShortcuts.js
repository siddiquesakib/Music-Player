export const SEEK_STEP_MS = 5000;
export const VOLUME_STEP = 5;

export const KEYBOARD_SHORTCUT_GROUPS = [
  {
    title: "Playback",
    items: [
      { keys: "Space", action: "Play / pause" },
      { keys: "← / →", action: "Previous / next track" },
      { keys: "Ctrl+← / Ctrl+→", action: "Seek backward / forward 5 seconds" },
      { keys: "Ctrl+↑ / Ctrl+↓", action: "Volume up / down" },
      { keys: "Ctrl+M", action: "Mute / unmute" },
    ],
  },
  {
    title: "Track list focus",
    items: [
      { keys: "↑ / ↓", action: "Focus previous / next visible track without playing" },
      { keys: "Enter", action: "Play the focused track" },
    ],
  },
  {
    title: "Library and app",
    items: [
      { keys: "Ctrl+F", action: "Focus library search" },
      { keys: "Ctrl+O", action: "Add music folder" },
      { keys: "Ctrl+N", action: "Create playlist" },
    ],
  },
  {
    title: "Application",
    items: [
      { keys: "Esc", action: "Close dialog, menu, queue, or overlay" },
      { keys: "Ctrl+Q", action: "Quit application" },
    ],
  },
];

export function classifyShortcutTarget(target) {
  if (!target || typeof target !== "object") {
    return {
      editable: false,
      interactive: false,
      trackRowSurface: false,
      spaceBlocked: false,
      arrowBlocked: false,
    };
  }
  const tagName = String(target.tagName || "").toUpperCase();
  const role = String(target.getAttribute?.("role") || "").toLowerCase();
  const editable =
    tagName === "INPUT" ||
    tagName === "TEXTAREA" ||
    tagName === "SELECT" ||
    Boolean(target.isContentEditable);
  const closest = (selector) => {
    try {
      return Boolean(target.closest?.(selector));
    } catch {
      return false;
    }
  };
  const interactive =
    editable ||
    tagName === "BUTTON" ||
    tagName === "A" ||
    tagName === "SUMMARY" ||
    ["button", "tab", "slider", "menuitem", "option", "link"].includes(role) ||
    closest(
      'button, a, summary, [role="button"], [role="tab"], [role="slider"], [role="menuitem"], [role="option"]',
    );
  const hasTrackRowClass = Boolean(
    target.classList?.contains?.("track-row-main"),
  );
  const trackRowSurface =
    hasTrackRowClass ||
    (!interactive && closest(".track-row-main"));
  const spaceBlocked = interactive;
  const arrowBlocked =
    editable ||
    ["slider", "listbox", "menu", "tablist"].includes(role) ||
    closest('.dropdown, [role="slider"], [role="listbox"], [role="menu"], [role="tablist"]');
  return {
    editable,
    interactive,
    trackRowSurface,
    spaceBlocked,
    arrowBlocked,
  };
}

export function resolveShortcutCommand(event, context = {}) {
  if (!event || context.blockingDialogOpen) return null;
  const key = String(event.key || "");
  const lower = key.toLowerCase();
  const primary = Boolean(event.ctrlKey || event.metaKey);
  const alt = Boolean(event.altKey);
  const shift = Boolean(event.shiftKey);
  const target = classifyShortcutTarget(event.target);

  if (primary && !alt && !shift) {
    if (key.startsWith("Arrow") && target.editable) return null;
    if (lower === "f") return { type: "focus-search" };
    if (lower === "o") return { type: "add-folder" };
    if (lower === "n") return { type: "new-playlist" };
    if (lower === "q") return { type: "quit" };
    if (lower === "m") return { type: "toggle-mute" };
    if (key === "ArrowLeft") return { type: "seek-backward" };
    if (key === "ArrowRight") return { type: "seek-forward" };
    if (key === "ArrowUp") return { type: "volume-up" };
    if (key === "ArrowDown") return { type: "volume-down" };
    return null;
  }

  if (primary || alt || shift || target.editable) return null;

  if (key === " " || key === "Spacebar") {
    if (target.spaceBlocked) return null;
    return { type: "toggle-play" };
  }
  if (target.arrowBlocked) return null;
  if (key === "ArrowLeft") return { type: "previous-track" };
  if (key === "ArrowRight") return { type: "next-track" };
  if (key === "ArrowUp") return { type: "navigate-up" };
  if (key === "ArrowDown") return { type: "navigate-down" };
  if (key === "Enter") {
    if (target.interactive && !target.trackRowSurface) return null;
    return { type: "play-focused" };
  }
  return null;
}

export function clampVolumeStep(current, delta) {
  const value = Number.isFinite(Number(current)) ? Number(current) : 100;
  return Math.max(0, Math.min(100, Math.round(value + delta)));
}

export function toggleMuteVolume(currentVolume, restoreVolume = 100) {
  const current = Number.isFinite(Number(currentVolume))
    ? Math.max(0, Math.min(100, Math.round(Number(currentVolume))))
    : 0;
  if (current > 0) {
    return { volume: 0, restoreVolume: current };
  }
  const restore =
    Number.isFinite(Number(restoreVolume)) && Number(restoreVolume) > 0
      ? Math.max(1, Math.min(100, Math.round(Number(restoreVolume))))
      : 100;
  return { volume: restore, restoreVolume: restore };
}

export function clampSeekStep(currentMs, deltaMs, durationMs) {
  const current = Number.isFinite(Number(currentMs)) ? Number(currentMs) : 0;
  const target = Math.max(0, current + deltaMs);
  if (Number.isFinite(Number(durationMs)) && Number(durationMs) > 0) {
    return Math.min(Number(durationMs), target);
  }
  return target;
}
