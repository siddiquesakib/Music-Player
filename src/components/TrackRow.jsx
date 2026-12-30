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
  onPlay = null,
  onToggleSelect,
  onOpenArtist = null,
  onOpenAlbum = null,
  onShowDetails,
}) {
  const title = trackTitle(track);
  const hasArtistName = Boolean(track.artist && track.artist.trim());
  const hasAlbumName = Boolean(track.album && track.album.trim());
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
            aria-label={isChecked ? `Deselect ${title}` : `Select ${title}`}
            title={isChecked ? `Deselect ${title}` : `Select ${title}`}
          />
        </span>
      )}
      <div
        className={`track-row-main${showTrackNumber ? " track-row-main-numbered" : ""}`}
        tabIndex={0}
        onClick={(event) => {
          if (event.target.closest?.(".track-link")) return;
          onSelect?.(track);
        }}
        onDoubleClick={(event) => {
          if (event.target.closest?.(".track-link")) return;
          event.preventDefault();
          onPlay?.(track);
        }}
        onFocus={(event) => {
          if (event.target === event.currentTarget) onSelect?.(track);
        }}
        title={
          track.offline
            ? `${track.path} — offline (folder not currently selected); single-click to focus, double-click to play`
            : `${track.path} — single-click to focus, double-click to play`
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
        {hasArtistName && onOpenArtist ? (
          <button
            type="button"
            className="track-artist track-link"
            onClick={(event) => {
              event.stopPropagation();
              onOpenArtist(track);
            }}
            onDoubleClick={(event) => event.stopPropagation()}
            title={`Open artist ${trackArtist(track)}`}
          >
            {trackArtist(track)}
          </button>
        ) : (
          <span className="track-artist">{trackArtist(track)}</span>
        )}
        {hasAlbumName && onOpenAlbum ? (
          <button
            type="button"
            className="track-album track-link"
            onClick={(event) => {
              event.stopPropagation();
              onOpenAlbum(track);
            }}
            onDoubleClick={(event) => event.stopPropagation()}
            title={`Open album: ${trackAlbum(track)}`}
          >
            {trackAlbum(track)}
          </button>
        ) : (
          <span className="track-album">{trackAlbum(track)}</span>
        )}
        <span className="track-format">{(track.format || "").toUpperCase()}</span>
        <span className="track-duration">{formatDuration(track.durationMs)}</span>
      </div>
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
