import { memo } from "react";

function TrackSelectionBar({
  totalCount = 0,
  selectedCount = 0,
  allSelected = false,
  onSelectAll,
  onClearSelection,
  onAddToPlaylist,
}) {
  return (
    <div className="track-selection-bar" role="region" aria-label="Track selection">
      <div className="track-selection-summary">
        <span className="track-selection-count" aria-live="polite">
          {selectedCount} selected
        </span>
        <span className="track-selection-total">
          of {totalCount} shown
        </span>
      </div>
      <div className="track-selection-actions">
        <button
          type="button"
          className="library-button track-selection-button"
          onClick={onSelectAll}
          disabled={totalCount === 0 || allSelected}
          title="Select all tracks shown in the current list"
        >
          Select all
        </button>
        <button
          type="button"
          className="library-button track-selection-button"
          onClick={onClearSelection}
          disabled={selectedCount === 0}
          title="Clear selected tracks"
        >
          Clear selection
        </button>
        <button
          type="button"
          className="library-button library-button-primary track-selection-button"
          onClick={onAddToPlaylist}
          disabled={selectedCount === 0}
          title="Add all selected tracks to one or more playlists"
        >
          Add to Playlist…
        </button>
      </div>
    </div>
  );
}

export default memo(TrackSelectionBar);
