import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";
import AlbumsView from "./AlbumsView";
import TrackList from "./TrackList";
import { formatTotalDuration } from "../trackFormat";

function ArtistDetails({
  artist,
  activeTrackPath,
  isPlaying,
  selectedTrackId,
  backLabel = "Back to Artists",
  onBack,
  onOpenAlbum,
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
  if (!artist) return null;
  const playArtistTrack = onPlayTrack ?? onSelectTrack;

  const totalDuration = formatTotalDuration(artist.totalDurationMs);
  const trackCountLabel = `${artist.trackCount} ${
    artist.trackCount === 1 ? "track" : "tracks"
  }`;
  const albumCountLabel =
    artist.albumCount > 0
      ? `${artist.albumCount} ${artist.albumCount === 1 ? "album" : "albums"}`
      : null;

  const realAlbums = artist.albums.filter((album) => !album.isUnknownAlbum);

  return (
    <section
      className="detail-view"
      aria-label={`Artist details: ${artist.name}`}
    >
      <div className="detail-nav">
        <button type="button" className="detail-back-button" onClick={onBack}>
          <span aria-hidden="true">←</span> {backLabel}
        </button>
      </div>

      <header className="detail-header">
        <AlbumArtwork
          path={artist.artworkPath}
          size={132}
          className="detail-artwork detail-artwork-round"
          alt={`${artist.name} artwork`}
        />
        <div className="detail-header-info">
          <span className="detail-eyebrow">Artist</span>
          <h2 className="detail-title">{artist.name}</h2>
          <div className="detail-meta">
            <span>{trackCountLabel}</span>
            {albumCountLabel && <span> · {albumCountLabel}</span>}
            {totalDuration && <span> · {totalDuration}</span>}
          </div>
          {artist.tracks.length > 0 && (
            <div className="detail-actions">
              <button
                type="button"
                className="library-button library-button-primary"
                onClick={() => playArtistTrack?.(artist.tracks[0])}
                title="Play this artist's tracks"
              >
                Play artist
              </button>
              {onAddToQueue && (
                <button
                  type="button"
                  className="library-button"
                  onClick={onAddToQueue}
                  title="Add this artist's tracks to the play queue"
                >
                  Add artist to queue
                </button>
              )}
            </div>
          )}
        </div>
      </header>

      {realAlbums.length > 0 && (
        <div className="detail-section">
          <h3 className="detail-section-title">Albums</h3>
          <AlbumsView
            albums={realAlbums}
            activeTrackPath={activeTrackPath}
            onOpenAlbum={(albumId) => onOpenAlbum(albumId, artist.key)}
          />
        </div>
      )}

      <div className="detail-section">
        <h3 className="detail-section-title">Tracks</h3>
        <TrackList
          tracks={artist.tracks}
          activeTrackPath={activeTrackPath}
          isPlaying={isPlaying}
          selectedTrackId={selectedTrackId}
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
      </div>
    </section>
  );
}

export default memo(ArtistDetails);
