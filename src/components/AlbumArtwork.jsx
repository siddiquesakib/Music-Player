import { useMemo, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

function artworkUrl(path) {
  if (!path) return null;
  try {
    return convertFileSrc(path, "artwork");
  } catch {
    return null;
  }
}

export default function AlbumArtwork({
  path,
  alt = "Album artwork",
  size = 40,
  className = "",
}) {
  const [failedPath, setFailedPath] = useState(null);
  const src = useMemo(() => artworkUrl(path), [path]);
  const showImage = Boolean(src) && failedPath !== path;
  const style = size != null ? { width: size, height: size } : undefined;

  return (
    <div className={`album-art${className ? ` ${className}` : ""}`} style={style}>
      {showImage ? (
        <img
          src={src}
          alt={alt}
          loading="lazy"
          onError={() => setFailedPath(path)}
        />
      ) : (
        <span className="album-art-fallback" aria-hidden="true">
          &#9835;
        </span>
      )}
    </div>
  );
}
