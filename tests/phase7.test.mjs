import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  coverageStatusLabel,
  getActiveLyricIndex,
  lyricsEmptyState,
  normalizeLyricsDocument,
  parseLrcEditorText,
} from "../src/lyricsUtils.js";

const lyricsView = readFileSync(
  new URL("../src/components/LyricsView.jsx", import.meta.url),
  "utf8",
);
const trackDetails = readFileSync(
  new URL("../src/components/TrackDetails.jsx", import.meta.url),
  "utf8",
);
const diagnostics = readFileSync(
  new URL("../src/components/DiagnosticsPanel.jsx", import.meta.url),
  "utf8",
);
const coverageAudit = readFileSync(
  new URL("../src/components/LyricsCoverageAudit.jsx", import.meta.url),
  "utf8",
);
const css = readFileSync(new URL("../src/App.css", import.meta.url), "utf8");

test("editor parser skips blank timed markers and supports realistic timestamp forms", () => {
  const blank = parseLrcEditorText(
    "[00:01.00]\n[00:02.00]Line\n[00:12.00] \n[00:15.00]Next",
  );
  assert.equal(blank.hasTimedLines, true);
  assert.equal(blank.malformedLines.length, 0);
  assert.deepEqual(
    blank.lines.map((line) => [line.timeMs, line.text]),
    [
      [2000, "Line"],
      [15000, "Next"],
    ],
  );

  const realistic = parseLrcEditorText(
    "\uFEFF[ti:Synthetic]\n[offset:+500]\n[00:12,34]Comma\r\n[00:12.345]Millis\r\n[01:02:12.34]Hours\r\n[00:20.00][00:25.00]Repeat\r\n[00:30.00]প্রথম\r\n",
  );
  assert.equal(realistic.malformedLines.length, 0);
  assert.deepEqual(
    realistic.lines.map((line) => [line.timeMs, line.text]),
    [
      [12_840, "Comma"],
      [12_845, "Millis"],
      [20_500, "Repeat"],
      [25_500, "Repeat"],
      [30_500, "প্রথম"],
      [3_732_840, "Hours"],
    ],
  );

  const negatives = parseLrcEditorText("[offset:-500]\n[00:00.10]First\n[00:02.00]Second");
  assert.deepEqual(
    negatives.lines.map((line) => line.timeMs),
    [0, 1500],
  );

  const equal = parseLrcEditorText("[00:01.00][00:01.00]Equal\n[00:02.00]Later");
  assert.equal(getActiveLyricIndex(equal.lines, 999), -1);
  assert.equal(getActiveLyricIndex(equal.lines, 1000), 1);
  assert.equal(getActiveLyricIndex(equal.lines, 1500), 1);
  assert.equal(getActiveLyricIndex(equal.lines, 2000), 2);
  assert.equal(getActiveLyricIndex(equal.lines, 500), -1);
});

test("coverage statuses and empty-state copy distinguish missing and broken lyrics", () => {
  assert.equal(coverageStatusLabel("embedded_synced"), "Embedded synchronized lyrics");
  assert.equal(coverageStatusLabel("identity_mismatch"), "Lyrics exist but do not match this track");
  assert.equal(coverageStatusLabel("parse_failed"), "Lyrics found but could not be parsed");
  assert.equal(coverageStatusLabel("empty"), "Lyrics are empty");
  assert.equal(coverageStatusLabel("no_local_lyrics"), "No local lyrics");

  const mismatch = normalizeLyricsDocument({
    source: "invalid",
    coverageStatus: "identity_mismatch",
    statusReason: "lyrics title does not match track title",
  });
  assert.equal(mismatch.coverageStatus, "identity_mismatch");
  assert.equal(mismatch.statusReason, "lyrics title does not match track title");
  assert.equal(lyricsEmptyState(mismatch).title, "Lyrics do not match this track");

  const failed = normalizeLyricsDocument({
    source: "invalid",
    coverageStatus: "parse_failed",
    statusReason: "Line 2: invalid timestamp",
  });
  assert.equal(lyricsEmptyState(failed).title, "Local lyrics could not be parsed");
  assert.match(lyricsEmptyState(failed).subtitle, /invalid timestamp/);

  const empty = normalizeLyricsDocument({
    source: "invalid",
    coverageStatus: "empty",
    statusReason: "Vorbis tag LYRICS is empty",
  });
  assert.equal(lyricsEmptyState(empty).title, "Local lyrics are empty");

  const none = normalizeLyricsDocument({ source: "not_found" });
  assert.equal(none.coverageStatus, "no_local_lyrics");
  assert.equal(lyricsEmptyState(none).title, "No local lyrics found");

  const plain = normalizeLyricsDocument({
    source: "user_plain",
    synchronized: false,
    plainText: "প্রথম\nSecond",
    coverageStatus: "user_plain",
  });
  assert.equal(plain.coverageStatus, "user_plain");
  assert.equal(plain.synchronized, false);
});

test("Phase 7 UI exposes coverage explanations, track details, and library audit", () => {
  assert.match(lyricsView, /lyricsEmptyState/);
  assert.match(lyricsView, /Plain lyrics · not synchronized \(no timestamps present\)/);

  assert.match(trackDetails, /coverageStatusLabel/);
  assert.match(trackDetails, /Lyrics Status/);
  assert.match(trackDetails, /Selection Reason/);
  assert.match(trackDetails, /Lyrics Lines/);
  assert.match(trackDetails, /Rejected Lyrics Sources/);
  assert.match(trackDetails, /malformed/);

  assert.match(diagnostics, /coverageStatusLabel/);
  assert.match(diagnostics, /coverageStatus/);
  assert.match(diagnostics, /coverageReason/);
  assert.match(diagnostics, /selectionReason/);
  assert.match(diagnostics, /malformedLineCount/);
  assert.match(diagnostics, /candidate\.matchReason/);
  assert.match(diagnostics, /LyricsCoverageAudit/);

  assert.match(coverageAudit, /get_library_lyrics_coverage/);
  assert.match(coverageAudit, /Needs attention/);
  assert.match(coverageAudit, /Identity mismatch/);
  assert.match(coverageAudit, /Parse failed/);
  assert.match(coverageAudit, /Empty lyrics/);
  assert.match(coverageAudit, /No local lyrics/);
  assert.match(coverageAudit, /Show more/);
  assert.match(coverageAudit, /memo\(/);

  assert.match(css, /\.lyrics-coverage-summary/);
  assert.match(css, /\.lyrics-coverage-table/);
  assert.match(css, /\.lyrics-coverage-status\.status-identity_mismatch/);
  assert.match(css, /\.lyrics-coverage-status\.status-embedded_synced/);
});
