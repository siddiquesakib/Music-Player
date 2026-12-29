import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";
import TrackList from "./TrackList";
import { formatTotalDuration } from "../trackFormat";

function PlaylistDetails({
  playlist,
  tracks,
  activeTrackPath,
  isPlaying,
  selectedTrackId,
  trackActions,
  onPlay,
  onAddToQueue,
  onRename,
  onDelete,
  onSelectTrack,
  onShowDetails,
}) {
  if (!playlist) return null;

  const hasTracks = tracks.length > 0;
  const countLabel = `${tracks.length} ${
    tracks.length === 1 ? "track" : "tracks"
  }`;
  const totalDuration = formatTotalDuration(playlist.totalDurationMs);

  return (
    <section
      className="detail-view"
      aria-label={`Playlist details: ${playlist.name}`}
    >
      <header className="detail-header playlist-detail-header">
        <AlbumArtwork
          path={tracks[0]?.artworkPath}
          size={148}
          className="detail-artwork"
          alt={`${playlist.name} artwork`}
        />
        <div className="detail-header-info">
          <span className="detail-eyebrow">Playlist</span>
          <h2 className="detail-title">{playlist.name}</h2>
          <div className="detail-meta">
            <span>{countLabel}</span>
            {totalDuration && <span> · {totalDuration}</span>}
          </div>
          <div className="detail-actions playlist-detail-actions">
            <button
              type="button"
              className="library-button library-button-primary"
              onClick={onPlay}
              disabled={!hasTracks}
            >
              Play
            </button>
            <button
              type="button"
              className="library-button"
              onClick={onAddToQueue}
              disabled={!hasTracks}
            >
              Add to Queue
            </button>
            <button type="button" className="library-button" onClick={onRename}>
              Rename
            </button>
            <button
              type="button"
              className="library-button library-button-danger-outline"
              onClick={onDelete}
            >
              Delete
            </button>
          </div>
        </div>
      </header>

      {hasTracks ? (
        <TrackList
          tracks={tracks}
          activeTrackPath={activeTrackPath}
          isPlaying={isPlaying}
          selectedTrackId={selectedTrackId}
          showArtwork
          trackActions={trackActions}
          onSelect={onSelectTrack}
          onShowDetails={onShowDetails}
        />
      ) : (
        <div className="library-empty-state playlist-empty-state">
          <p className="library-empty-title">This playlist is empty</p>
          <p className="library-empty-subtitle">
            Use the ⋯ menu on any track and choose “Add to Playlist” to add it
            here.
          </p>
        </div>
      )}
    </section>
  );
}

export default memo(PlaylistDetails);
