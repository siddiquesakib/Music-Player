import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";

const ArtistCard = memo(function ArtistCard({ artist, isActive, onOpen }) {
  const metaParts = [
    `${artist.trackCount} ${artist.trackCount === 1 ? "track" : "tracks"}`,
  ];
  if (artist.albumCount > 0) {
    metaParts.push(
      `${artist.albumCount} ${artist.albumCount === 1 ? "album" : "albums"}`,
    );
  }

  return (
    <button
      type="button"
      className={`media-card artist-card${isActive ? " active" : ""}`}
      onClick={() => onOpen(artist.key)}
      title={artist.name}
    >
      <AlbumArtwork
        path={artist.artworkPath}
        size={null}
        className="media-card-art artist-card-art"
        alt={`${artist.name} artwork`}
      />
      <div className="media-card-body">
        <div className="media-card-title">{artist.name}</div>
        <div className="media-card-meta">{metaParts.join(" · ")}</div>
      </div>
    </button>
  );
});

function ArtistsView({ artists, activeTrackPath, onOpenArtist }) {
  return (
    <div className="media-grid">
      {artists.map((artist) => {
        const isActive =
          Boolean(activeTrackPath) &&
          artist.tracks.some((track) => track.path === activeTrackPath);
        return (
          <ArtistCard
            key={artist.key}
            artist={artist}
            isActive={isActive}
            onOpen={onOpenArtist}
          />
        );
      })}
    </div>
  );
}

export default memo(ArtistsView);
