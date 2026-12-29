import assert from "node:assert/strict";
import test from "node:test";
import {
  EMPTY_LYRICS,
  getActiveLyricIndex,
  hasLyrics,
  lyricsSourceIndicator,
  lyricsSourceLabel,
  normalizeLyricsDocument,
  selectLyricsViewState,
  shouldApplyLyricsResponse,
  splitPlainLyrics,
} from "../src/lyricsUtils.js";

test("normalizes synchronized lyrics, sorts lines, and rejects malformed lines", () => {
  const document = normalizeLyricsDocument({
    source: "lrc_synced",
    synchronized: true,
    lines: [
      { timeMs: 3000, text: "Third" },
      { timeMs: null, text: "ignored" },
      { timeMs: "1500", text: "Second" },
      { timeMs: 0, text: "প্রথম" },
    ],
    plainText: "should not be shown",
  });
  assert.equal(document.source, "lrc_synced");
  assert.equal(document.synchronized, true);
  assert.deepEqual(
    document.lines.map((line) => line.text),
    ["প্রথম", "Second", "Third"],
  );
  assert.equal(document.plainText, null);
  assert.equal(hasLyrics(document), true);
  assert.equal(lyricsSourceLabel(document.source), "Local .lrc · synchronized");
});

test("unsynchronized lyrics stay plain and are never treated as timed", () => {
  const bangla = "প্রথম লাইন\nদ্বিতীয় লাইন\n\nThird line";
  const document = normalizeLyricsDocument({
    source: "embedded_plain",
    synchronized: true, // even if a malformed payload claims sync
    lines: [{ timeMs: 1000, text: "not a timed lyric" }],
    plainText: bangla,
  });
  assert.equal(document.synchronized, false);
  assert.deepEqual(document.lines, []);
  assert.equal(document.plainText, bangla);
  assert.deepEqual(splitPlainLyrics(document.plainText), [
    "প্রথম লাইন",
    "দ্বিতীয় লাইন",
    "",
    "Third line",
  ]);
  assert.equal(getActiveLyricIndex(document.lines, 5000), -1);
  assert.equal(lyricsSourceLabel(document.source), "Embedded lyrics");
});

test("active line selection follows forward and backward seeks, including equal timestamps", () => {
  const lines = [
    { timeMs: 500, text: "One" },
    { timeMs: 1500, text: "Two" },
    { timeMs: 3000, text: "Three A" },
    { timeMs: 3000, text: "Three B" },
    { timeMs: 5000, text: "Four" },
  ];
  assert.equal(getActiveLyricIndex(lines, 0), -1);
  assert.equal(getActiveLyricIndex(lines, 499), -1);
  assert.equal(getActiveLyricIndex(lines, 500), 0);
  assert.equal(getActiveLyricIndex(lines, 1499), 0);
  assert.equal(getActiveLyricIndex(lines, 1500), 1);
  assert.equal(getActiveLyricIndex(lines, 3000), 3);
  assert.equal(getActiveLyricIndex(lines, 4999), 3);
  assert.equal(getActiveLyricIndex(lines, 5000), 4);
  // Seeking backward immediately selects the earlier active line.
  assert.equal(getActiveLyricIndex(lines, 1200), 0);
  assert.equal(getActiveLyricIndex(lines, 3200), 3);
  assert.equal(getActiveLyricIndex([], 1000), -1);
  assert.equal(getActiveLyricIndex(null, 1000), -1);
});

test("selectLyricsViewState clears old track lyrics immediately on track switch", () => {
  const loadedTrackOne = {
    trackId: 1,
    loading: false,
    document: normalizeLyricsDocument({
      source: "lrc_synced",
      synchronized: true,
      lines: [{ timeMs: 1000, text: "Track one lyric" }],
    }),
    error: null,
  };
  // Same track renders the resolved document.
  const same = selectLyricsViewState({
    activeTrackId: 1,
    lyricsState: loadedTrackOne,
    enabled: true,
  });
  assert.equal(same.loading, false);
  assert.equal(same.document.lines[0].text, "Track one lyric");

  // Switching tracks hides the old document before the new fetch starts.
  const switched = selectLyricsViewState({
    activeTrackId: 2,
    lyricsState: loadedTrackOne,
    enabled: true,
  });
  assert.equal(switched.document, null);
  assert.equal(switched.loading, true);
  assert.equal(switched.error, null);

  // Loading state for the matching new track is preserved.
  const loadingTrackTwo = selectLyricsViewState({
    activeTrackId: 2,
    lyricsState: { trackId: 2, loading: true, document: null, error: null },
    enabled: true,
  });
  assert.equal(loadingTrackTwo.document, null);
  assert.equal(loadingTrackTwo.loading, true);

  // Closed lyrics view or no active track renders nothing and is not loading.
  assert.deepEqual(
    selectLyricsViewState({
      activeTrackId: 1,
      lyricsState: loadedTrackOne,
      enabled: false,
    }),
    { document: null, loading: false, error: null },
  );
  assert.deepEqual(
    selectLyricsViewState({ activeTrackId: null, lyricsState: null, enabled: true }),
    { document: null, loading: false, error: null },
  );
});

test("empty, rejected, txt, and source-detail states normalize safely", () => {
  const empty = normalizeLyricsDocument(null);
  assert.equal(empty.source, "not_found");
  assert.equal(empty.synchronized, false);
  assert.equal(hasLyrics(empty), false);
  assert.equal(hasLyrics(EMPTY_LYRICS), false);
  assert.equal(hasLyrics({ ...EMPTY_LYRICS, plainText: "   " }), false);
  assert.equal(lyricsSourceLabel("not_found"), "");
  assert.equal(lyricsSourceLabel("txt_plain"), "Local .txt · plain text");
  assert.equal(lyricsSourceLabel("invalid"), "Local lyrics rejected");

  const rejected = normalizeLyricsDocument({
    source: "invalid",
    synchronized: true,
    lines: [{ timeMs: 1000, text: "must not render" }],
    plainText: "must not render",
  });
  assert.equal(rejected.source, "invalid");
  assert.equal(rejected.synchronized, false);
  assert.deepEqual(rejected.lines, []);
  assert.equal(rejected.plainText, null);
  assert.equal(hasLyrics(rejected), false);

  const txt = normalizeLyricsDocument({
    source: "txt_plain",
    synchronized: false,
    lines: [],
    plainText: "প্রথম লাইন\nSecond line",
    sourceDetail: "Local file Song.txt",
  });
  assert.equal(txt.sourceDetail, "Local file Song.txt");
  assert.equal(
    lyricsSourceIndicator(txt),
    "Local .txt · plain text · Local file Song.txt",
  );
  assert.equal(hasLyrics(txt), true);

  const synced = normalizeLyricsDocument({
    source: "embedded_synced",
    synchronized: true,
    lines: [{ timeMs: 1000, text: "One" }],
    sourceDetail: "Embedded tag SYNCEDLYRICS",
  });
  assert.equal(
    lyricsSourceIndicator(synced),
    "Embedded synchronized lyrics · Embedded tag SYNCEDLYRICS",
  );

  assert.equal(
    shouldApplyLyricsResponse({
      trackId: 1,
      requestId: 4,
      currentRequestId: 4,
      currentTrackId: 1,
    }),
    true,
  );
  // Previous track response after switching tracks is discarded.
  assert.equal(
    shouldApplyLyricsResponse({
      trackId: 1,
      requestId: 4,
      currentRequestId: 5,
      currentTrackId: 2,
    }),
    false,
  );
  assert.equal(
    shouldApplyLyricsResponse({
      trackId: 2,
      requestId: 5,
      currentRequestId: 6,
      currentTrackId: 2,
    }),
    false,
  );
  assert.equal(
    shouldApplyLyricsResponse({
      trackId: 2,
      requestId: 5,
      currentRequestId: 5,
      currentTrackId: 2,
      cancelled: true,
    }),
    false,
  );
});
