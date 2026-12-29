export function fileNameWithoutExtension(fileName) {
  if (typeof fileName !== "string" || !fileName) return "";
  const dot = fileName.lastIndexOf(".");
  return dot > 0 ? fileName.slice(0, dot) : fileName;
}

export function trackTitle(track) {
  if (track?.title) return track.title;
  return (
    fileNameWithoutExtension(track?.fileName) ||
    track?.fileName ||
    "Unknown Title"
  );
}

export function trackArtist(track) {
  return track?.artist || "Unknown Artist";
}

export function trackAlbum(track) {
  return track?.album || "Unknown Album";
}

export function trackGenre(track) {
  return track?.genre || "Unknown Genre";
}

export function formatDuration(durationMs) {
  if (!Number.isFinite(durationMs) || durationMs <= 0) return "--:--";
  const totalSeconds = Math.floor(durationMs / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export function formatTotalDuration(durationMs) {
  if (!Number.isFinite(durationMs) || durationMs <= 0) return null;
  const totalSeconds = Math.floor(durationMs / 1000);
  if (totalSeconds < 60) return `${totalSeconds} sec`;
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  if (hours > 0) {
    return minutes > 0 ? `${hours} hr ${minutes} min` : `${hours} hr`;
  }
  return `${minutes} min`;
}

export function formatSampleRate(rate) {
  if (!Number.isFinite(rate) || rate <= 0) return "—";
  const khz = rate / 1000;
  return `${khz.toFixed(2).replace(/\.?0+$/, "")} kHz`;
}

export function formatBitDepth(bits) {
  return Number.isFinite(bits) && bits > 0 ? `${bits}-bit` : "—";
}

export function formatChannels(channels) {
  if (!Number.isFinite(channels) || channels <= 0) return "—";
  if (channels === 1) return "Mono";
  if (channels === 2) return "Stereo";
  return `${channels} channels`;
}

export function formatFileSize(bytes) {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  const digits = value >= 10 ? 1 : 2;
  const formatted = value.toFixed(digits).replace(/\.?0+$/, "");
  return `${formatted} ${units[index]}`;
}
