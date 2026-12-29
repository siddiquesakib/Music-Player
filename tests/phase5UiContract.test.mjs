import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const css = readFileSync(new URL("../src/App.css", import.meta.url), "utf8");
const nowPlaying = readFileSync(
  new URL("../src/components/NowPlayingView.jsx", import.meta.url),
  "utf8",
);
const lyricsView = readFileSync(
  new URL("../src/components/LyricsView.jsx", import.meta.url),
  "utf8",
);
const diagnostics = readFileSync(
  new URL("../src/components/DiagnosticsPanel.jsx", import.meta.url),
  "utf8",
);

function ruleBody(source, selector, fromIndex = 0) {
  const start = source.indexOf(selector, fromIndex);
  assert.notEqual(start, -1, `missing CSS rule ${selector}`);
  const open = source.indexOf("{", start);
  const close = source.indexOf("}", open);
  return source.slice(open + 1, close);
}

function lastRuleBody(source, selector) {
  const start = source.lastIndexOf(selector);
  return ruleBody(source, selector, start);
}

test("library track headers are sticky, glass-backed, and aligned with row grids", () => {
  const header = ruleBody(css, ".track-list-header {");
  assert.match(header, /position:\s*sticky/);
  assert.match(header, /top:\s*0/);
  assert.match(header, /z-index:\s*\d+/);
  assert.match(header, /background-color:/);
  assert.match(header, /backdrop-filter:/);
  assert.match(header, /grid-template-columns:/);

  const rowMain = ruleBody(css, ".track-row-main {");
  assert.match(rowMain, /grid-template-columns:/);
  // Header and row use the same content-column sizing and gap, with the final
  // header column matching the 56px row action column.
  assert.match(
    header,
    /40px\s+minmax\(0,\s*1\.6fr\)\s+minmax\(0,\s*1fr\)\s+minmax\(0,\s*1fr\)\s+58px\s+64px\s+56px/,
  );
  assert.match(
    rowMain,
    /40px\s+minmax\(0,\s*1\.6fr\)\s+minmax\(0,\s*1fr\)\s+minmax\(0,\s*1fr\)\s+58px\s+64px/,
  );
});

test("expanded Now Playing and Lyrics views expose the required controls and labels", () => {
  for (const handler of [
    "onTogglePlay",
    "onSeek",
    "onSetVolume",
    "onPrevious",
    "onNext",
    "onToggleShuffle",
    "onCycleRepeat",
    "onToggleQueue",
    "onShowDetails",
    "onModeChange",
  ]) {
    assert.match(nowPlaying, new RegExp(handler), `missing ${handler}`);
  }
  assert.match(nowPlaying, /role="tab"/);
  assert.match(nowPlaying, /aria-label="Seek"/);
  assert.match(nowPlaying, /aria-label="Volume"/);
  assert.match(nowPlaying, /LyricsView/);
  assert.match(nowPlaying, /queuePanel/);
  assert.match(lyricsView, /getActiveLyricIndex/);
  assert.match(lyricsView, /aria-label="Synchronized lyrics"/);
  assert.match(lyricsView, /No local lyrics found/);
  assert.match(lyricsView, /not synchronized/);
  assert.match(diagnostics, /player_get_engine_health/);
  assert.match(diagnostics, /player_get_diagnostics/);
  assert.match(diagnostics, /player_get_state/);
  assert.match(diagnostics, /get_track_lyrics_diagnostics/);
  assert.match(nowPlaying, /lyricsDocument/);
  const audioPlayer = readFileSync(
    new URL("../src/hooks/useAudioPlayer.js", import.meta.url),
    "utf8",
  );
  assert.match(audioPlayer, /player_play_file_at/);
  assert.match(audioPlayer, /positionMs/);
});

test("Phase 5.1 Now Playing and lyrics refinements include responsive layout and clear active-line styling", () => {
  const phaseStart = css.indexOf("Phase 5.1 — UI refinement");
  assert.notEqual(phaseStart, -1);
  const refinedCss = css.slice(phaseStart);

  const mainStage = ruleBody(refinedCss, ".now-playing-main-stage {");
  assert.match(
    mainStage,
    /grid-template-columns:\s*minmax\(220px,\s*340px\)\s+minmax\(0,\s*1fr\)/,
  );
  assert.match(mainStage, /text-align:\s*left/);

  const overlay = ruleBody(refinedCss, ".now-playing-overlay {");
  assert.match(overlay, /backdrop-filter:\s*none/);

  const lyricsPanel = ruleBody(refinedCss, ".now-playing-lyrics-panel {");
  assert.match(lyricsPanel, /background-color:/);

  const activeLine = ruleBody(refinedCss, ".lyrics-line.active {");
  assert.match(activeLine, /font-weight:\s*750/);
  assert.match(activeLine, /background-color:/);
  assert.match(activeLine, /border-left-color:/);

  assert.match(refinedCss, /@media \(max-width: 780px\)/);
  assert.match(refinedCss, /@media \(max-width: 1000px\)/);
  assert.match(refinedCss, /@media \(max-height: 680px\) and \(min-width: 781px\)/);

  // The expanded transport exposes a progress fill variable used by both UIs.
  assert.match(nowPlaying, /--range-progress/);
  const playerBar = readFileSync(
    new URL("../src/components/PlayerBar.jsx", import.meta.url),
    "utf8",
  );
  assert.match(playerBar, /--range-progress/);
});
