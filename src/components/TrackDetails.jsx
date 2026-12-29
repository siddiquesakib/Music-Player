import { memo, useEffect } from "react";
import AlbumArtwork from "./AlbumArtwork";
import {
  formatBitDepth,
  formatChannels,
  formatDuration,
  formatFileSize,
  formatSampleRate,
  trackAlbum,
  trackArtist,
  trackGenre,
  trackTitle,
} from "../trackFormat";

function TrackDetails({ track, onClose }) {
  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape") onClose?.();
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose]);

  if (!track) return null;

  const title = trackTitle(track);
  const artist = trackArtist(track);
  const fields = [
    ["Title", title],
    ["Artist", artist],
    ["Album", trackAlbum(track)],
    ["Album Artist", track.albumArtist || "—"],
    ["Genre", trackGenre(track)],
    ["Track Number", track.trackNumber ?? "—"],
    ["Disc Number", track.discNumber ?? "—"],
    ["Year", track.date || track.year || "—"],
    ["Composer", track.composer || "—"],
    ["Comment", track.comment || "—"],
    ["Format", (track.format || "—").toUpperCase()],
    ["Codec", track.codec || "—"],
    ["Sample Rate", formatSampleRate(track.sampleRate)],
    ["Bit Depth", formatBitDepth(track.bitDepth)],
    ["Channels", formatChannels(track.channels)],
    ["Duration", formatDuration(track.durationMs)],
    ["File Size", formatFileSize(track.sizeBytes)],
    ["Location", track.path || "—"],
  ];

  return (
    <div className="modal-backdrop" role="presentation" onClick={onClose}>
      <section
        className="track-details"
        role="dialog"
        aria-modal="true"
        aria-label={`Track details for ${title}`}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="track-details-header">
          <div className="track-details-heading">
            <AlbumArtwork
              path={track.artworkPath}
              size={72}
              alt={`${trackAlbum(track)} artwork`}
            />
            <div>
              <h2 className="track-details-title">{title}</h2>
              <p className="track-details-subtitle">
                {artist} · {trackAlbum(track)}
              </p>
            </div>
          </div>
          <button
            type="button"
            className="track-details-close"
            aria-label="Close track details"
            onClick={onClose}
          >
            ×
          </button>
        </header>
        <dl className="track-details-grid">
          {fields.map(([label, value]) => (
            <div className="track-details-row" key={label}>
              <dt>{label}</dt>
              <dd title={typeof value === "string" ? value : undefined}>
                {value}
              </dd>
            </div>
          ))}
        </dl>
      </section>
    </div>
  );
}

export default memo(TrackDetails);
