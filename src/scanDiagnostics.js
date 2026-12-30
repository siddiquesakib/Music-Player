export const SCAN_CATEGORY_LABELS = {
  access: "Access error",
  decoding: "Decode error",
  "unsupported-audio": "Unsupported audio",
  "other-file": "Other file",
  database: "Database error",
  "metadata-fallback": "Metadata fallback",
};

function asCount(value) {
  const number = Number(value);
  return Number.isFinite(number) && number > 0 ? Math.floor(number) : 0;
}

export function normalizeScanIssue(issue) {
  if (!issue || typeof issue !== "object") return null;
  return {
    path: typeof issue.path === "string" ? issue.path : "",
    relativePath:
      typeof issue.relativePath === "string" ? issue.relativePath : "",
    category: typeof issue.category === "string" ? issue.category : "other-file",
    reason: typeof issue.reason === "string" ? issue.reason : "",
  };
}

export function normalizeScanReport(result) {
  if (!result || typeof result !== "object") return null;
  const skippedFiles = Array.isArray(result.skippedFiles)
    ? result.skippedFiles.map(normalizeScanIssue).filter(Boolean)
    : [];
  const metadataIssues = Array.isArray(result.metadataIssues)
    ? result.metadataIssues.map(normalizeScanIssue).filter(Boolean)
    : [];
  return {
    foldersScanned: asCount(result.foldersScanned),
    filesSeen: asCount(result.filesSeen),
    tracksIndexed: asCount(result.tracksIndexed),
    skippedCount: asCount(result.skippedCount),
    totalAudioFiles: asCount(result.totalAudioFiles),
    supportedAudioFiles: asCount(result.supportedAudioFiles),
    newTracks: asCount(result.newTracks),
    existingTracks: asCount(result.existingTracks),
    unsupportedAudioFiles: asCount(result.unsupportedAudioFiles),
    otherExcludedFiles: asCount(result.otherExcludedFiles),
    accessErrors: asCount(result.accessErrors),
    decodingErrors: asCount(result.decodingErrors),
    metadataFallbackTracks: asCount(result.metadataFallbackTracks),
    databaseErrors: asCount(result.databaseErrors),
    activeTracks: asCount(result.activeTracks),
    offlineTracks: asCount(result.offlineTracks),
    skippedFiles,
    metadataIssues,
  };
}

export function scanIssueDisplayPath(issue) {
  if (!issue || typeof issue !== "object") return "Unknown file";
  if (issue.relativePath) return issue.relativePath;
  const path = typeof issue.path === "string" ? issue.path : "";
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path || "Unknown file";
}

export function scanCategoryLabel(category) {
  return SCAN_CATEGORY_LABELS[category] || "Other";
}

export function summarizeScanReport(rawReport) {
  const report = normalizeScanReport(rawReport);
  if (!report) return null;
  const difference = report.activeTracks - report.supportedAudioFiles;
  const activeMatchesSupported =
    difference === 0 &&
    report.accessErrors === 0 &&
    report.decodingErrors === 0 &&
    report.databaseErrors === 0;
  const differences = [];
  if (report.decodingErrors > 0) {
    differences.push(`${report.decodingErrors} decode error${report.decodingErrors === 1 ? "" : "s"}`);
  }
  if (report.accessErrors > 0) {
    differences.push(`${report.accessErrors} access error${report.accessErrors === 1 ? "" : "s"}`);
  }
  if (report.databaseErrors > 0) {
    differences.push(`${report.databaseErrors} database error${report.databaseErrors === 1 ? "" : "s"}`);
  }
  if (difference < 0 && differences.length === 0) {
    differences.push("overlapping folders or duplicate paths were deduplicated");
  } else if (difference > 0 && differences.length === 0) {
    differences.push("preserved tracks from other folders remain active");
  }
  return {
    ...report,
    difference,
    activeMatchesSupported,
    differenceExplanation: differences.join(", "),
    breakdown: [
      {
        key: "supported",
        label: "Supported FLAC/WAV discovered",
        value: report.supportedAudioFiles,
      },
      {
        key: "active",
        label: "Active library tracks",
        value: report.activeTracks,
      },
      { key: "new", label: "New tracks", value: report.newTracks },
      { key: "existing", label: "Already known", value: report.existingTracks },
      {
        key: "unsupported",
        label: "Unsupported audio",
        value: report.unsupportedAudioFiles,
      },
      { key: "other", label: "Other files skipped", value: report.otherExcludedFiles },
      { key: "access", label: "Access errors", value: report.accessErrors },
      { key: "decoding", label: "Decode errors", value: report.decodingErrors },
      {
        key: "metadata",
        label: "Metadata fallbacks",
        value: report.metadataFallbackTracks,
      },
      { key: "database", label: "Database errors", value: report.databaseErrors },
    ],
  };
}
