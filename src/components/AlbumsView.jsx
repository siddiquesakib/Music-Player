import { memo } from "react";
import AlbumArtwork from "./AlbumArtwork";

const AlbumCard = memo(function AlbumCard({ album, isActive, onOpen }) {
  const metaParts = [
    `${album.trackCount} ${album.trackCount === 1 ? "track" : "tracks"}`,
  ];
  if (album.isUnknownAlbum) {
    metaParts.push("No album tag");
  } else if (album.year != null) {
    metaParts.push(String(album.year));
  }

  return (
    <button
      type="button"
      className={`media-card${isActive ? " active" : ""}`}
      onClick={() => onOpen(album.id)}
      title={`${album.title} — ${album.artist}`}
    >
      <AlbumArtwork
        path={album.artworkPath}
        size={null}
        className="media-card-art"
        alt={`${album.title} artwork`}
      />
      <div className="media-card-body">
        <div className="media-card-title">{album.title}</div>
        <div className="media-card-subtitle">{album.artist}</div>
        <div className="media-card-meta">{metaParts.join(" · ")}</div>
      </div>
    </button>
  );
});

function AlbumsView({ albums, activeTrackPath, onOpenAlbum }) {
  return (
    <div className="media-grid">
      {albums.map((album) => {
        const isActive =
          Boolean(activeTrackPath) &&
          album.tracks.some((track) => track.path === activeTrackPath);
        return (
          <AlbumCard
            key={album.id}
            album={album}
            isActive={isActive}
            onOpen={onOpenAlbum}
          />
        );
      })}
    </div>
  );
}

export default memo(AlbumsView);
