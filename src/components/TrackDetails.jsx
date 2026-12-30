import { memo, useEffect } from "react";
import AlbumArtwork from "./AlbumArtwork";
import {
  coverageStatusLabel,
  formatSyncOffset,
  hasLyrics,
  lyricsSourceIndicator,
} from "../lyricsUtils";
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

function TrackDetails({
  track,
  lyricsDocument = null,
  lyricsDiagnostics = null,
  lyricsLoading = false,
  fileAvailable = null,
  fileChecking = false,
  onClose,
}) {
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
  const lyricsAvailable = hasLyrics(lyricsDocument);
  let selectedLyrics = "—";
  if (lyricsLoading) {
    selectedLyrics = "Loading…";
  } else if (lyricsAvailable) {
    selectedLyrics = lyricsSourceIndicator(lyricsDocument) || "Local lyrics";
  } else if (lyricsDocument?.source === "invalid") {
    selectedLyrics = "Local lyrics rejected";
  } else if (lyricsDocument) {
    selectedLyrics = "No local lyrics found";
  }
  let lyricsSync = "—";
  if (lyricsLoading) {
    lyricsSync = "Loading…";
  } else if (lyricsAvailable) {
    lyricsSync = lyricsDocument.synchronized
      ? `Synchronized${
          lyricsDocument.syncOffsetMs
            ? ` · ${formatSyncOffset(lyricsDocument.syncOffsetMs)} adjustment`
            : ""
        }`
      : "Unsynchronized (plain text)";
  }
  let embeddedLyrics = "—";
  if (lyricsLoading) {
    embeddedLyrics = "Loading…";
  } else if (lyricsDiagnostics) {
    embeddedLyrics = lyricsDiagnostics.embeddedDetected
      ? `Detected${
          lyricsDiagnostics.embeddedTags?.length
            ? ` (${lyricsDiagnostics.embeddedTags.join(", ")})`
            : ""
        }`
      : "Not detected";
  }
  let lyricsStatus = "—";
  if (lyricsLoading) {
    lyricsStatus = "Loading…";
  } else if (lyricsDiagnostics) {
    const label = coverageStatusLabel(lyricsDiagnostics.coverageStatus);
    lyricsStatus = lyricsDiagnostics.coverageReason
      ? `${label} · ${lyricsDiagnostics.coverageReason}`
      : label;
  } else if (lyricsDocument?.coverageStatus) {
    lyricsStatus = coverageStatusLabel(lyricsDocument.coverageStatus);
  }
  const lyricsSelection =
    lyricsLoading
      ? "Loading…"
      : lyricsDiagnostics?.selectionReason || "—";
  const lyricsCounts = lyricsLoading
    ? "Loading…"
    : lyricsDiagnostics
      ? `${lyricsDiagnostics.lineCount ?? 0} total · ${
          lyricsDiagnostics.timestampedLineCount ?? 0
        } timed · ${lyricsDiagnostics.malformedLineCount ?? 0} malformed`
      : "—";
  const rejectedReasons = Array.isArray(lyricsDiagnostics?.rejectedReasons)
    ? lyricsDiagnostics.rejectedReasons
    : [];
  const rejectedSummary = lyricsLoading
    ? "Loading…"
    : rejectedReasons.length > 0
      ? `${rejectedReasons.length} reason${
          rejectedReasons.length === 1 ? "" : "s"
        } · ${rejectedReasons[0]}`
      : "None";
  const fileAvailability = fileChecking
    ? "Checking…"
    : fileAvailable === true
      ? "Available"
      : fileAvailable === false
        ? "Missing or unreadable"
        : "—";
  const libraryStatus = track.offline
    ? "Offline — folder not currently selected"
    : "Active library track";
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
    ["Library Status", libraryStatus],
    ["File Availability", fileAvailability],
    ["Artwork", track.artworkPath ? "Available (embedded)" : "Not available"],
    ["Embedded Lyrics", embeddedLyrics],
    ["Lyrics Status", lyricsStatus],
    ["Selected Lyrics Source", selectedLyrics],
    ["Selection Reason", lyricsSelection],
    ["Lyrics Lines", lyricsCounts],
    ["Rejected Lyrics Sources", rejectedSummary],
    ["Lyrics Synchronization", lyricsSync],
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
