import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";
import TrackActionsMenu from "./TrackActionsMenu";
import {
  formatDuration,
  trackAlbum,
  trackArtist,
  trackTitle,
} from "../trackFormat";

function TrackRow({
  track,
  isActive,
  isPlaying = false,
  isSelected = false,
  showTrackNumber = false,
  showArtwork = true,
  selectionEnabled = false,
  isChecked = false,
  actions = null,
  onSelect,
  onToggleSelect,
  onShowDetails,
}) {
  const title = trackTitle(track);
  const rowClasses = [
    "track-row",
    track.offline ? "track-row-offline" : "",
    selectionEnabled ? "track-row-selectable" : "",
    isChecked ? "track-row-checked" : "",
    showTrackNumber ? "track-row-numbered" : "",
    isActive ? "active" : "",
    isSelected ? "selected" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={rowClasses} data-track-id={track.id}>
      {selectionEnabled && (
        <span className="track-select-control">
          <input
            type="checkbox"
            className="track-select-checkbox"
            checked={isChecked}
            onChange={() => onToggleSelect?.(track)}
            onClick={(event) => event.stopPropagation()}
            aria-label={isChecked ? `Deselect ${title}` : `Select ${title}`}
            title={isChecked ? `Deselect ${title}` : `Select ${title}`}
          />
        </span>
      )}
      <button
        type="button"
        className={`track-row-main${showTrackNumber ? " track-row-main-numbered" : ""}`}
        onClick={() => onSelect?.(track)}
        title={
          track.offline
            ? `${track.path} — offline (folder not currently selected)`
            : track.path
        }
        aria-current={isActive ? "true" : undefined}
      >
        {showTrackNumber && (
          <span className="track-number" aria-hidden="true">
            {isActive && isPlaying
              ? "▶"
              : track.trackNumber != null && track.trackNumber > 0
                ? track.trackNumber
                : "–"}
          </span>
        )}
        {showArtwork && (
          <AlbumArtwork
            path={track.artworkPath}
            size={40}
            alt={`${trackAlbum(track)} artwork`}
          />
        )}
        <span className="track-title">
          {!showTrackNumber && isActive && (
            <span
              className={`track-playing-indicator${isPlaying ? " playing" : ""}`}
              aria-hidden="true"
            >
              {isPlaying ? "▶" : "❚❚"}
            </span>
          )}
          <span className="track-title-text">{title}</span>
          {track.offline && (
            <span
              className="track-offline-badge"
              title="Folder is not currently selected; playlist and lyric data are preserved"
            >
              Offline
            </span>
          )}
        </span>
        <span className="track-artist">{trackArtist(track)}</span>
        <span className="track-album">{trackAlbum(track)}</span>
        <span className="track-format">{(track.format || "").toUpperCase()}</span>
        <span className="track-duration">{formatDuration(track.durationMs)}</span>
      </button>
      <div className="track-row-actions">
        <button
          type="button"
          className="track-details-button"
          aria-label={`Track details for ${title}`}
          title="Track details"
          onClick={() => onShowDetails?.(track)}
        >
          <svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor" aria-hidden="true">
            <path d="M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20Zm0 4a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3Zm1 5v7h-2v-7h2Z" />
          </svg>
        </button>
        {actions && <TrackActionsMenu track={track} actions={actions} />}
      </div>
    </div>
  );
}

export default memo(TrackRow);
