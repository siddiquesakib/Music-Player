import { trackTitle } from "./trackFormat.js";

export const UNKNOWN_FILTER_KEY = "__unknown__";
export const UNKNOWN_ARTIST_KEY = "__unknown_artist__";
export const DEFAULT_SORT = { field: "title", direction: "asc" };
export const EMPTY_FILTERS = {
  format: "",
  artist: "",
  album: "",
  genre: "",
};

const COLLATOR = new Intl.Collator(undefined, {
  sensitivity: "base",
  numeric: true,
});

const YEAR_PATTERN = /^(\d{4})\b/;

/**
 * Trim, collapse internal whitespace, and apply Unicode NFC normalization so
 * text with combining sequences (including Bangla) groups and matches reliably.
 */
export function normalizeText(value) {
  if (typeof value !== "string") return "";
  return value.normalize("NFC").trim().replace(/\s+/g, " ");
}

/**
 * Case-insensitive, Unicode-normalized key suitable for search and grouping.
 */
export function normalizeKey(value) {
  return normalizeText(value).toLocaleLowerCase();
}

export function artistKeyForTrack(track) {
  if (!track || typeof track !== "object") return UNKNOWN_ARTIST_KEY;
  const artistKey = normalizeKey(track.artist);
  const albumArtistKey = normalizeKey(track.albumArtist);
  return artistKey || albumArtistKey || UNKNOWN_ARTIST_KEY;
}

export function albumIdForTrack(track) {
  if (!track || typeof track !== "object") return null;
  const albumKey = normalizeKey(track.album);
  if (!albumKey) return null;
  const artistKey =
    normalizeKey(track.albumArtist) ||
    normalizeKey(track.artist) ||
    UNKNOWN_ARTIST_KEY;
  return `album:${albumKey}\0${artistKey}`;
}

export function extractYear(track) {
  if (Number.isFinite(track?.year) && track.year > 0) {
    return Math.trunc(track.year);
  }
  if (typeof track?.date === "string") {
    const match = track.date.trim().match(YEAR_PATTERN);
    if (match) {
      const parsed = Number(match[1]);
      if (Number.isFinite(parsed) && parsed > 0) return parsed;
    }
  }
  return null;
}

export function defaultDirectionForField(field) {
  return field === "added" ? "desc" : "asc";
}

function compareText(a, b) {
  return COLLATOR.compare(a, b);
}

/**
 * Precompute normalized metadata and search text once per library update so
 * instant search, filtering, sorting, and grouping stay fast on large libraries.
 */
export function indexTracks(tracks) {
  if (!Array.isArray(tracks) || tracks.length === 0) return [];
  return tracks.map((track) => {
    const title = normalizeText(trackTitle(track));
    const titleKey = normalizeKey(title);
    const artistRaw = normalizeText(track.artist);
    const artistKey = normalizeKey(artistRaw);
    const albumArtistRaw = normalizeText(track.albumArtist);
    const albumArtistKey = normalizeKey(albumArtistRaw);
    const albumRaw = normalizeText(track.album);
    const albumKey = normalizeKey(albumRaw);
    const genreRaw = normalizeText(track.genre);
    const genreKey = normalizeKey(genreRaw);
    const fileNameRaw = normalizeText(track.fileName);
    const fileNameKey = normalizeKey(fileNameRaw);
    const formatKey = normalizeKey(track.format);
    const primaryArtistRaw = artistRaw || albumArtistRaw;
    const primaryArtistKey = artistKey || albumArtistKey;
    const effectiveAlbumArtistRaw = albumArtistRaw || artistRaw;
    const effectiveAlbumArtistKey = albumArtistKey || artistKey;

    const searchText = [
      titleKey,
      artistKey,
      albumKey,
      albumArtistKey,
      genreKey,
      fileNameKey,
    ].join("\0");

    return {
      track,
      title,
      titleKey,
      artistRaw,
      artistKey,
      albumArtistRaw,
      albumArtistKey,
      primaryArtistRaw,
      primaryArtistKey,
      effectiveAlbumArtistRaw,
      effectiveAlbumArtistKey,
      albumRaw,
      albumKey,
      genreRaw,
      genreKey,
      fileNameRaw,
      formatKey,
      year: extractYear(track),
      durationMs:
        Number.isFinite(track.durationMs) && track.durationMs > 0
          ? track.durationMs
          : null,
      trackNumber:
        Number.isFinite(track.trackNumber) && track.trackNumber > 0
          ? track.trackNumber
          : null,
      discNumber:
        Number.isFinite(track.discNumber) && track.discNumber > 0
          ? track.discNumber
          : null,
      searchText,
    };
  });
}

function recordCasing(map, key, label) {
  let counts = map.get(key);
  if (!counts) {
    counts = new Map();
    map.set(key, counts);
  }
  counts.set(label, (counts.get(label) || 0) + 1);
}

function pickCanonicalLabel(counts, fallback) {
  if (!counts || counts.size === 0) return fallback;
  let bestLabel = fallback;
  let bestCount = -1;
  for (const [label, count] of counts) {
    if (
      count > bestCount ||
      (count === bestCount && compareText(label, bestLabel) < 0)
    ) {
      bestLabel = label;
      bestCount = count;
    }
  }
  return bestLabel;
}

function buildOptionList(casingMap, hasUnknown, unknownLabel) {
  const options = [];
  for (const [key, counts] of casingMap) {
    options.push({
      value: key,
      label: pickCanonicalLabel(counts, key),
    });
  }
  options.sort((a, b) => compareText(a.label, b.label));
  if (hasUnknown) {
    options.push({ value: UNKNOWN_FILTER_KEY, label: unknownLabel });
  }
  return options;
}

/**
 * Derive compact filter dropdown options from the full indexed library.
 */
export function deriveFilterOptions(indexedTracks) {
  const formats = new Set();
  const artists = new Map();
  const albums = new Map();
  const genres = new Map();
  let hasUnknownArtist = false;
  let hasUnknownAlbum = false;
  let hasUnknownGenre = false;

  for (const entry of indexedTracks) {
    if (entry.formatKey) formats.add(entry.formatKey);

    if (entry.primaryArtistKey) {
      recordCasing(artists, entry.primaryArtistKey, entry.primaryArtistRaw);
    } else {
      hasUnknownArtist = true;
    }

    if (entry.albumKey) {
      recordCasing(albums, entry.albumKey, entry.albumRaw);
    } else {
      hasUnknownAlbum = true;
    }

    if (entry.genreKey) {
      recordCasing(genres, entry.genreKey, entry.genreRaw);
    } else {
      hasUnknownGenre = true;
    }
  }

  const orderedFormats = ["flac", "wav"].filter((fmt) => formats.has(fmt));
  for (const fmt of [...formats].sort()) {
    if (!orderedFormats.includes(fmt)) orderedFormats.push(fmt);
  }

  return {
    formats: (orderedFormats.length > 0 ? orderedFormats : ["flac", "wav"]).map(
      (fmt) => ({
        value: fmt,
        label: fmt.toUpperCase(),
      }),
    ),
    artists: buildOptionList(artists, hasUnknownArtist, "Unknown Artist"),
    albums: buildOptionList(albums, hasUnknownAlbum, "Unknown Album"),
    genres: buildOptionList(genres, hasUnknownGenre, "Unknown Genre"),
  };
}

export function hasActiveFilters(filters) {
  return Boolean(
    filters?.format || filters?.artist || filters?.album || filters?.genre,
  );
}

export function countActiveFilters(filters) {
  if (!filters) return 0;
  return [filters.format, filters.artist, filters.album, filters.genre].filter(
    Boolean,
  ).length;
}

/**
 * Filter indexed tracks by search query (Unicode-safe, multi-term across
 * title, artist, album, album artist, genre, and filename) plus active filters.
 */
export function filterIndexedTracks(indexedTracks, query, filters) {
  const normalizedQuery = normalizeKey(query);
  const terms = normalizedQuery ? normalizedQuery.split(" ").filter(Boolean) : [];
  const formatFilter = normalizeKey(filters?.format);
  const artistFilter = filters?.artist || "";
  const albumFilter = filters?.album || "";
  const genreFilter = filters?.genre || "";

  if (
    terms.length === 0 &&
    !formatFilter &&
    !artistFilter &&
    !albumFilter &&
    !genreFilter
  ) {
    return indexedTracks;
  }

  return indexedTracks.filter((entry) => {
    if (formatFilter && entry.formatKey !== formatFilter) return false;

    if (artistFilter) {
      if (artistFilter === UNKNOWN_FILTER_KEY) {
        if (entry.primaryArtistKey) return false;
      } else if (entry.primaryArtistKey !== artistFilter) {
        return false;
      }
    }

    if (albumFilter) {
      if (albumFilter === UNKNOWN_FILTER_KEY) {
        if (entry.albumKey) return false;
      } else if (entry.albumKey !== albumFilter) {
        return false;
      }
    }

    if (genreFilter) {
      if (genreFilter === UNKNOWN_FILTER_KEY) {
        if (entry.genreKey) return false;
      } else if (entry.genreKey !== genreFilter) {
        return false;
      }
    }

    if (terms.length > 0) {
      for (let i = 0; i < terms.length; i += 1) {
        if (!entry.searchText.includes(terms[i])) return false;
      }
    }

    return true;
  });
}

function compareOptionalText(a, b, dir) {
  const aEmpty = !a;
  const bEmpty = !b;
  if (aEmpty && bEmpty) return 0;
  if (aEmpty) return 1;
  if (bEmpty) return -1;
  return compareText(a, b) * dir;
}

function compareOptionalNumber(a, b, dir) {
  const aEmpty = a == null;
  const bEmpty = b == null;
  if (aEmpty && bEmpty) return 0;
  if (aEmpty) return 1;
  if (bEmpty) return -1;
  return (a - b) * dir;
}

function compareEntryTieBreaker(a, b) {
  const titleCmp = compareText(a.title, b.title);
  if (titleCmp !== 0) return titleCmp;
  const artistCmp = compareText(a.primaryArtistRaw, b.primaryArtistRaw);
  if (artistCmp !== 0) return artistCmp;
  const albumCmp = compareText(a.albumRaw, b.albumRaw);
  if (albumCmp !== 0) return albumCmp;
  return (a.track.id || 0) - (b.track.id || 0);
}

/**
 * Return a new sorted array of indexed entries without mutating source data.
 * Missing metadata always sorts last in both directions, and deterministic
 * tie-breakers guarantee stable ordering.
 */
export function sortIndexedTracks(indexedTracks, sort = DEFAULT_SORT) {
  const field = sort?.field || DEFAULT_SORT.field;
  const direction = sort?.direction === "desc" ? -1 : 1;

  const sorted = indexedTracks.slice();
  sorted.sort((a, b) => {
    let cmp = 0;
    switch (field) {
      case "title":
        cmp = compareText(a.title, b.title) * direction;
        break;
      case "artist":
        cmp = compareOptionalText(
          a.primaryArtistRaw,
          b.primaryArtistRaw,
          direction,
        );
        break;
      case "album":
        cmp = compareOptionalText(a.albumRaw, b.albumRaw, direction);
        break;
      case "duration":
        cmp = compareOptionalNumber(a.durationMs, b.durationMs, direction);
        break;
      case "added":
        cmp = ((a.track.id || 0) - (b.track.id || 0)) * direction;
        break;
      case "trackNumber":
        cmp = compareOptionalNumber(a.trackNumber, b.trackNumber, direction);
        if (cmp === 0) {
          cmp = compareOptionalNumber(a.discNumber, b.discNumber, direction);
        }
        if (cmp === 0) {
          cmp = compareOptionalText(a.albumRaw, b.albumRaw, 1);
        }
        break;
      default:
        cmp = compareText(a.title, b.title) * direction;
        break;
    }

    if (cmp !== 0) return cmp;
    return compareEntryTieBreaker(a, b);
  });

  return sorted;
}

function compareAlbumTracks(a, b) {
  const discA = a.discNumber ?? 1;
  const discB = b.discNumber ?? 1;
  if (discA !== discB) return discA - discB;

  const trackCmp = compareOptionalNumber(a.trackNumber, b.trackNumber, 1);
  if (trackCmp !== 0) return trackCmp;

  const titleCmp = compareText(a.title, b.title);
  if (titleCmp !== 0) return titleCmp;

  return (a.track.id || 0) - (b.track.id || 0);
}

function pickAlbumYear(yearCounts) {
  if (yearCounts.size === 0) return null;
  let bestYear = null;
  let bestCount = -1;
  for (const [year, count] of yearCounts) {
    if (count > bestCount || (count === bestCount && year < bestYear)) {
      bestYear = year;
      bestCount = count;
    }
  }
  return bestYear;
}

/**
 * Build album collections from indexed tracks.
 *
 * Tracks with album metadata group by normalized (album, albumArtist || artist)
 * so identically named albums by different artists never merge unless tagged
 * with a shared album artist. Tracks without album metadata stay separate
 * (keyed by track id) so unrelated files are never lumped into one fake album.
 */
export function buildAlbums(indexedTracks) {
  const groups = new Map();

  for (const entry of indexedTracks) {
    const isUnknownAlbum = !entry.albumKey;
    const artistKey = entry.effectiveAlbumArtistKey || UNKNOWN_ARTIST_KEY;
    const id = isUnknownAlbum
      ? `single:${entry.track.id}`
      : `album:${entry.albumKey}\0${artistKey}`;

    let group = groups.get(id);
    if (!group) {
      group = {
        id,
        isUnknownAlbum,
        albumKey: entry.albumKey,
        artistKey,
        nameCounts: new Map(),
        artistCounts: new Map(),
        yearCounts: new Map(),
        entries: [],
        artworkPath: null,
        totalDurationMs: 0,
        hasDuration: false,
      };
      groups.set(id, group);
    }

    if (!isUnknownAlbum) {
      recordCasing(group.nameCounts, entry.albumKey, entry.albumRaw);
    }
    if (entry.effectiveAlbumArtistRaw) {
      recordCasing(
        group.artistCounts,
        artistKey,
        entry.effectiveAlbumArtistRaw,
      );
    }
    if (entry.year != null) {
      group.yearCounts.set(entry.year, (group.yearCounts.get(entry.year) || 0) + 1);
    }
    if (!group.artworkPath && entry.track.artworkPath) {
      group.artworkPath = entry.track.artworkPath;
    }
    if (entry.durationMs != null) {
      group.totalDurationMs += entry.durationMs;
      group.hasDuration = true;
    }

    group.entries.push(entry);
  }

  const albums = [];
  for (const group of groups.values()) {
    group.entries.sort(compareAlbumTracks);
    const firstEntry = group.entries[0];
    const title = group.isUnknownAlbum
      ? firstEntry.title
      : pickCanonicalLabel(
          group.nameCounts.get(group.albumKey),
          firstEntry.albumRaw,
        );
    const artist = group.artistCounts.has(group.artistKey)
      ? pickCanonicalLabel(
          group.artistCounts.get(group.artistKey),
          "Unknown Artist",
        )
      : "Unknown Artist";
    const year = pickAlbumYear(group.yearCounts);
    const artworkPath =
      group.entries.find((e) => e.track.artworkPath)?.track.artworkPath ?? null;

    albums.push({
      id: group.id,
      title,
      artist,
      artistKey: group.artistKey,
      isUnknownAlbum: group.isUnknownAlbum,
      year,
      artworkPath,
      trackCount: group.entries.length,
      totalDurationMs: group.hasDuration ? group.totalDurationMs : null,
      entries: group.entries,
      tracks: group.entries.map((e) => e.track),
    });
  }

  albums.sort((a, b) => {
    if (a.isUnknownAlbum !== b.isUnknownAlbum) {
      return a.isUnknownAlbum ? 1 : -1;
    }
    const titleCmp = compareText(a.title, b.title);
    if (titleCmp !== 0) return titleCmp;
    return compareText(a.artist, b.artist);
  });

  return albums;
}

function compareArtistTracks(a, b) {
  const albumCmp = compareOptionalText(a.albumRaw, b.albumRaw, 1);
  if (albumCmp !== 0) return albumCmp;
  return compareAlbumTracks(a, b);
}

/**
 * Build artist collections grouped by normalized artist name (case- and
 * whitespace-insensitive). Tracks missing both artist and albumArtist are
 * grouped under "Unknown Artist".
 */
export function buildArtists(indexedTracks, albums) {
  const groups = new Map();

  for (const entry of indexedTracks) {
    const key = entry.primaryArtistKey || UNKNOWN_ARTIST_KEY;
    let group = groups.get(key);
    if (!group) {
      group = {
        key,
        isUnknown: key === UNKNOWN_ARTIST_KEY,
        nameCounts: new Map(),
        entries: [],
        totalDurationMs: 0,
        hasDuration: false,
      };
      groups.set(key, group);
    }

    if (entry.primaryArtistRaw) {
      recordCasing(group.nameCounts, key, entry.primaryArtistRaw);
    }
    if (entry.durationMs != null) {
      group.totalDurationMs += entry.durationMs;
      group.hasDuration = true;
    }
    group.entries.push(entry);
  }

  // Map albums to every artist that either owns the album or performs on it.
  const albumsByArtist = new Map();
  const trackToArtistKey = new Map();
  for (const entry of indexedTracks) {
    trackToArtistKey.set(
      entry.track.id,
      entry.primaryArtistKey || UNKNOWN_ARTIST_KEY,
    );
  }

  for (const album of albums) {
    const linkedArtists = new Set([album.artistKey]);
    for (const track of album.tracks) {
      const artistKey = trackToArtistKey.get(track.id);
      if (artistKey) linkedArtists.add(artistKey);
    }
    for (const artistKey of linkedArtists) {
      let list = albumsByArtist.get(artistKey);
      if (!list) {
        list = [];
        albumsByArtist.set(artistKey, list);
      }
      list.push(album);
    }
  }

  const artists = [];
  for (const group of groups.values()) {
    group.entries.sort(compareArtistTracks);
    const name = group.isUnknown
      ? "Unknown Artist"
      : pickCanonicalLabel(group.nameCounts.get(group.key), group.key);
    const relatedAlbums = (albumsByArtist.get(group.key) || []).slice();
    relatedAlbums.sort((a, b) => {
      if (a.isUnknownAlbum !== b.isUnknownAlbum) {
        return a.isUnknownAlbum ? 1 : -1;
      }
      if (a.year != null && b.year != null && a.year !== b.year) {
        return b.year - a.year;
      }
      if (a.year != null && b.year == null) return -1;
      if (a.year == null && b.year != null) return 1;
      return compareText(a.title, b.title);
    });

    const albumCount = relatedAlbums.filter((a) => !a.isUnknownAlbum).length;
    const artworkPath =
      relatedAlbums.find((a) => a.artworkPath)?.artworkPath ??
      group.entries.find((e) => e.track.artworkPath)?.track.artworkPath ??
      null;

    artists.push({
      key: group.key,
      name,
      isUnknown: group.isUnknown,
      artworkPath,
      trackCount: group.entries.length,
      albumCount,
      totalDurationMs: group.hasDuration ? group.totalDurationMs : null,
      albums: relatedAlbums,
      entries: group.entries,
      tracks: group.entries.map((e) => e.track),
    });
  }

  artists.sort((a, b) => {
    if (a.isUnknown !== b.isUnknown) return a.isUnknown ? 1 : -1;
    return compareText(a.name, b.name);
  });

  return artists;
}
