import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { trackTitle } from "../trackFormat";

const MENU_WIDTH = 196;
const MENU_ITEM_HEIGHT = 32;

export default function TrackActionsMenu({ track, actions }) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState({ top: 0, left: 0 });
  const triggerRef = useRef(null);
  const menuRef = useRef(null);

  const items = [];
  if (actions?.onPlayNow) {
    items.push({ key: "play", label: "Play", run: actions.onPlayNow });
  }
  if (actions?.onPlayNext) {
    items.push({ key: "next", label: "Play Next", run: actions.onPlayNext });
  }
  if (actions?.onAddToQueue) {
    items.push({
      key: "queue",
      label: "Add to Queue",
      run: actions.onAddToQueue,
    });
  }
  if (actions?.onAddToPlaylist) {
    items.push({
      key: "playlist",
      label: "Add to Playlist",
      run: actions.onAddToPlaylist,
    });
  }
  if (actions?.onRemoveFromPlaylist) {
    items.push({
      key: "remove",
      label: "Remove from Playlist",
      run: actions.onRemoveFromPlaylist,
      danger: true,
      dividerBefore: true,
    });
  }

  function openMenu() {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const menuHeight = items.length * MENU_ITEM_HEIGHT + 14;
    const left = Math.min(
      Math.max(8, rect.right - MENU_WIDTH),
      Math.max(8, window.innerWidth - MENU_WIDTH - 8),
    );
    let top = rect.bottom + 6;
    if (top + menuHeight > window.innerHeight - 8) {
      top = Math.max(8, rect.top - menuHeight - 6);
    }
    setPosition({ top, left });
    setOpen(true);
  }

  function closeMenu(restoreFocus = false) {
    setOpen(false);
    if (restoreFocus) triggerRef.current?.focus();
  }

  useEffect(() => {
    if (!open) return undefined;
    function handlePointerDown(event) {
      const target = event.target;
      if (
        triggerRef.current?.contains(target) ||
        menuRef.current?.contains(target)
      ) {
        return;
      }
      closeMenu();
    }
    function handleViewportChange() {
      closeMenu();
    }
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("resize", handleViewportChange);
    window.addEventListener("scroll", handleViewportChange, true);
    const frame = window.requestAnimationFrame(() => {
      menuRef.current
        ?.querySelector("button[role='menuitem']")
        ?.focus();
    });
    return () => {
      window.cancelAnimationFrame(frame);
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("resize", handleViewportChange);
      window.removeEventListener("scroll", handleViewportChange, true);
    };
  }, [open]);

  function handleMenuKeyDown(event) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
      return;
    }
    if (event.key === "Tab") {
      closeMenu();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const buttons = Array.from(
      menuRef.current?.querySelectorAll("button[role='menuitem']") || [],
    );
    if (buttons.length === 0) return;
    const currentIndex = buttons.indexOf(document.activeElement);
    const delta = event.key === "ArrowDown" ? 1 : -1;
    const nextIndex =
      (currentIndex + delta + buttons.length) % buttons.length;
    buttons[nextIndex]?.focus();
  }

  function handleItemClick(item) {
    closeMenu();
    item.run?.(track);
  }

  if (!track || items.length === 0) return null;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`track-more-button${open ? " open" : ""}`}
        aria-label={`More actions for ${trackTitle(track)}`}
        aria-haspopup="menu"
        aria-expanded={open}
        title="Track actions"
        onClick={() => (open ? closeMenu() : openMenu())}
      >
        <svg
          viewBox="0 0 24 24"
          width="16"
          height="16"
          fill="currentColor"
          aria-hidden="true"
        >
          <circle cx="5" cy="12" r="1.8" />
          <circle cx="12" cy="12" r="1.8" />
          <circle cx="19" cy="12" r="1.8" />
        </svg>
      </button>
      {open &&
        createPortal(
          <div
            ref={menuRef}
            className="track-action-menu"
            role="menu"
            aria-label={`Actions for ${trackTitle(track)}`}
            style={{ top: position.top, left: position.left }}
            onKeyDown={handleMenuKeyDown}
          >
            {items.map((item) => (
              <div key={item.key}>
                {item.dividerBefore && (
                  <div className="track-action-divider" role="separator" />
                )}
                <button
                  type="button"
                  role="menuitem"
                  className={`track-action-item${item.danger ? " danger" : ""}`}
                  onClick={() => handleItemClick(item)}
                >
                  {item.label}
                </button>
              </div>
            ))}
          </div>,
          document.body,
        )}
    </>
  );
}
