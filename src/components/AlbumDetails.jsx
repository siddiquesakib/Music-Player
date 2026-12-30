import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";
import TrackList from "./TrackList";
import { formatTotalDuration } from "../trackFormat";

function AlbumDetails({
  album,
  activeTrackPath,
  isPlaying,
  selectedTrackId,
  backLabel = "Back to Albums",
  onBack,
  onOpenArtist,
  trackActions = null,
  selectionEnabled = false,
  selectedTrackIdSet = null,
  allSelected = false,
  someSelected = false,
  onSelectTrack,
  onPlayTrack = null,
  onOpenArtistTrack = null,
  onOpenAlbumTrack = null,
  onToggleTrackSelection,
  onToggleSelectAll,
  onAddToQueue = null,
  onShowDetails,
}) {
  if (!album) return null;
  const playAlbumTrack = onPlayTrack ?? onSelectTrack;

  const totalDuration = formatTotalDuration(album.totalDurationMs);
  const trackCountLabel = `${album.trackCount} ${
    album.trackCount === 1 ? "track" : "tracks"
  }`;

  return (
    <section className="detail-view" aria-label={`Album details: ${album.title}`}>
      <div className="detail-nav">
        <button type="button" className="detail-back-button" onClick={onBack}>
          <span aria-hidden="true">←</span> {backLabel}
        </button>
      </div>

      <header className="detail-header">
        <AlbumArtwork
          path={album.artworkPath}
          size={148}
          className="detail-artwork"
          alt={`${album.title} artwork`}
        />
        <div className="detail-header-info">
          <span className="detail-eyebrow">
            {album.isUnknownAlbum ? "Single / Unknown Album" : "Album"}
          </span>
          <h2 className="detail-title">{album.title}</h2>
          <div className="detail-meta">
            {onOpenArtist && album.artistKey ? (
              <button
                type="button"
                className="detail-artist-link"
                onClick={() => onOpenArtist(album.artistKey)}
              >
                {album.artist}
              </button>
            ) : (
              <span>{album.artist}</span>
            )}
            {album.isUnknownAlbum && <span> · Unknown Album</span>}
            {album.year != null && <span> · {album.year}</span>}
            <span> · {trackCountLabel}</span>
            {totalDuration && <span> · {totalDuration}</span>}
          </div>
          {album.tracks.length > 0 && (
            <div className="detail-actions">
              <button
                type="button"
                className="library-button library-button-primary"
                onClick={() => playAlbumTrack?.(album.tracks[0])}
                title="Play this album from the first track"
              >
                Play album
              </button>
              {onAddToQueue && (
                <button
                  type="button"
                  className="library-button"
                  onClick={onAddToQueue}
                  title="Add every track in this album to the play queue"
                >
                  Add album to queue
                </button>
              )}
            </div>
          )}
        </div>
      </header>

      <TrackList
        tracks={album.tracks}
        activeTrackPath={activeTrackPath}
        isPlaying={isPlaying}
        selectedTrackId={selectedTrackId}
        showTrackNumber
        showArtwork
        selectionEnabled={selectionEnabled}
        selectedTrackIdSet={selectedTrackIdSet}
        allSelected={allSelected}
        someSelected={someSelected}
        trackActions={trackActions}
        onSelect={onSelectTrack}
        onPlayTrack={onPlayTrack}
        onOpenArtist={onOpenArtistTrack}
        onOpenAlbum={onOpenAlbumTrack}
        onToggleSelect={onToggleTrackSelection}
        onToggleSelectAll={onToggleSelectAll}
        onShowDetails={onShowDetails}
      />
    </section>
  );
}

export default memo(AlbumDetails);
