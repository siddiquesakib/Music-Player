import { memo, useState } from "react";
import AlbumArtwork from "./AlbumArtwork";
import {
  formatDuration,
  trackAlbum,
  trackArtist,
  trackTitle,
} from "../trackFormat";

function QueuePanel({
  entries,
  currentEntryId,
  isPlaying,
  upcomingCount,
  onClose,
  onPlayEntry,
  onRemoveEntry,
  onClearQueue,
  onReorder,
  onMove,
}) {
  const [draggingId, setDraggingId] = useState(null);
  const [dropTarget, setDropTarget] = useState(null);
  const hasEntries = entries.length > 0;

  function clearDragState() {
    setDraggingId(null);
    setDropTarget(null);
  }

  function handleDragOver(event, entry) {
    event.preventDefault();
    if (!draggingId || draggingId === entry.entryId) return;
    const rect = event.currentTarget.getBoundingClientRect();
    const placeAfter = event.clientY > rect.top + rect.height / 2;
    setDropTarget({ entryId: entry.entryId, placeAfter });
    if (event.dataTransfer) event.dataTransfer.dropEffect = "move";
  }

  function handleDrop(event, entry) {
    event.preventDefault();
    const fromId =
      event.dataTransfer?.getData("text/plain") || draggingId;
    if (!fromId || fromId === entry.entryId) {
      clearDragState();
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const placeAfter =
      dropTarget?.entryId === entry.entryId
        ? dropTarget.placeAfter
        : event.clientY > rect.top + rect.height / 2;
    onReorder?.(fromId, entry.entryId, placeAfter);
    clearDragState();
  }

  return (
    <>
      <button
        type="button"
        className="queue-scrim"
        aria-label="Close play queue"
        onClick={onClose}
      />
      <aside className="queue-panel" aria-label="Play queue">
        <header className="queue-panel-header">
          <div className="queue-panel-heading">
            <h2 className="queue-panel-title">Play Queue</h2>
            <span className="queue-panel-summary">
              {entries.length} {entries.length === 1 ? "item" : "items"} ·{" "}
              {upcomingCount} upcoming
            </span>
          </div>
          <div className="queue-panel-actions">
            <button
              type="button"
              className="queue-clear-button"
              onClick={onClearQueue}
              disabled={!hasEntries}
            >
              Clear
            </button>
            <button
              type="button"
              className="queue-close-button"
              aria-label="Close play queue"
              title="Close queue"
              onClick={onClose}
            >
              ×
            </button>
          </div>
        </header>

        {hasEntries ? (
          <div
            className="queue-list"
            role="list"
            onDragLeave={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget)) {
                setDropTarget(null);
              }
            }}
          >
            {entries.map((entry, index) => {
              const track = entry.track;
              const isCurrent = entry.entryId === currentEntryId;
              const isDragging = draggingId === entry.entryId;
              const dropClass =
                dropTarget?.entryId === entry.entryId
                  ? dropTarget.placeAfter
                    ? " drop-after"
                    : " drop-before"
                  : "";
              const classes = [
                "queue-item",
                isCurrent ? "current" : "",
                isDragging ? " dragging" : "",
              ]
                .filter(Boolean)
                .join("");

              return (
                <div
                  key={entry.entryId}
                  role="listitem"
                  className={`${classes}${dropClass}`}
                  draggable
                  onDragStart={(event) => {
                    setDraggingId(entry.entryId);
                    if (event.dataTransfer) {
                      event.dataTransfer.effectAllowed = "move";
                      event.dataTransfer.setData("text/plain", entry.entryId);
                    }
                  }}
                  onDragEnd={clearDragState}
                  onDragOver={(event) => handleDragOver(event, entry)}
                  onDrop={(event) => handleDrop(event, entry)}
                >
                  <span className="queue-drag-handle" aria-hidden="true">
                    <svg
                      viewBox="0 0 24 24"
                      width="12"
                      height="12"
                      fill="currentColor"
                    >
                      <circle cx="9" cy="6" r="1.5" />
                      <circle cx="15" cy="6" r="1.5" />
                      <circle cx="9" cy="12" r="1.5" />
                      <circle cx="15" cy="12" r="1.5" />
                      <circle cx="9" cy="18" r="1.5" />
                      <circle cx="15" cy="18" r="1.5" />
                    </svg>
                  </span>
                  <button
                    type="button"
                    className="queue-item-main"
                    onClick={() => onPlayEntry?.(entry.entryId)}
                    title={
                      track
                        ? `Play ${trackTitle(track)}${
                            track.offline
                              ? " (offline — folder not currently selected)"
                              : ""
                          }`
                        : "Unavailable track"
                    }
                  >
                    <AlbumArtwork
                      path={track?.artworkPath}
                      size={36}
                      alt={
                        track ? `${trackAlbum(track)} artwork` : "Album artwork"
                      }
                    />
                    <span className="queue-item-meta">
                      <span className="queue-item-title">
                        {track ? trackTitle(track) : "Unavailable track"}
                      </span>
                      <span className="queue-item-artist">
                        {track
                          ? `${trackArtist(track)}${
                              track.album ? ` · ${trackAlbum(track)}` : ""
                            }${track.offline ? " · Offline" : ""}`
                          : "No longer in the library"}
                      </span>
                    </span>
                    {isCurrent && (
                      <span
                        className="queue-current-indicator"
                        aria-label={isPlaying ? "Now playing" : "Current track"}
                        title={isPlaying ? "Now playing" : "Current track"}
                      >
                        {isPlaying ? "▶" : "❚❚"}
                      </span>
                    )}
                    <span className="queue-item-duration">
                      {track ? formatDuration(track.durationMs) : "--:--"}
                    </span>
                  </button>
                  <div className="queue-item-actions">
                    <button
                      type="button"
                      className="queue-item-action"
                      aria-label="Move up"
                      title="Move up"
                      disabled={index === 0}
                      onClick={() => onMove?.(entry.entryId, -1)}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      className="queue-item-action"
                      aria-label="Move down"
                      title="Move down"
                      disabled={index === entries.length - 1}
                      onClick={() => onMove?.(entry.entryId, 1)}
                    >
                      ↓
                    </button>
                    <button
                      type="button"
                      className="queue-item-action queue-remove"
                      aria-label="Remove from queue"
                      title="Remove from queue"
                      onClick={() => onRemoveEntry?.(entry.entryId)}
                    >
                      ×
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="queue-empty">
            <div className="queue-empty-icon" aria-hidden="true">
              <svg
                viewBox="0 0 24 24"
                width="28"
                height="28"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.6"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <path d="M4 6h16M4 12h16M4 18h10" />
              </svg>
            </div>
            <p className="queue-empty-title">Queue is empty</p>
            <p className="queue-empty-hint">
              Use the track action menu to add songs, or play a track from your
              library to start a queue.
            </p>
          </div>
        )}
      </aside>
    </>
  );
}

export default memo(QueuePanel);
