//! Embedded album artwork storage, cleanup and serving.
//!
//! Artwork is stored content-addressed (SHA-256) inside the application data
//! directory so identical images shared by multiple tracks are written once
//! and the user's original music folders are never modified.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use tauri::http::{header, Method, Request, Response, StatusCode};
use tauri::{AppHandle, Manager};

use crate::metadata::{validate_artwork_image, MAX_ARTWORK_BYTES};

/// Subdirectory of the app data directory holding extracted artwork.
pub const ARTWORK_DIR_NAME: &str = "artwork";

/// File extensions the artwork manager may create and serve.
const ARTWORK_EXTENSIONS: &[&str] = &["jpg", "png", "gif", "bmp", "webp"];

/// Validate and store artwork bytes in `dir`, returning the content-addressed
/// file name. Existing files are reused without rewriting.
pub fn store_image(dir: &Path, data: &[u8]) -> Option<String> {
    if data.is_empty() || data.len() > MAX_ARTWORK_BYTES {
        return None;
    }
    let (_, extension) = validate_artwork_image(data)?;

    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut stem = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut stem, "{byte:02x}");
    }
    let file_name = format!("{stem}.{extension}");
    let path = dir.join(&file_name);
    if path.is_file() {
        return Some(file_name);
    }

    fs::create_dir_all(dir).ok()?;
    let tmp = dir.join(format!(".tmp-{}-{stem}", std::process::id()));
    if fs::write(&tmp, data).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        if path.is_file() {
            return Some(file_name);
        }
        return None;
    }
    Some(file_name)
}

/// Whether `name` is one of the content-addressed artwork file names this app
/// creates. Used before deleting files during cleanup and before serving them.
pub fn is_managed_artwork_file_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext_ok = ARTWORK_EXTENSIONS.contains(&ext);
    let stem_ok = stem.len() == 32
        && stem
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    ext_ok && stem_ok
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            output.push((high << 4) | low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    Some(output)
}

/// Extract the artwork file name from a protocol request path. Only the last
/// path component is used, so requests can never escape the artwork directory.
fn requested_file_name(uri_path: &str) -> Option<String> {
    let decoded = percent_decode(uri_path)?;
    let decoded = String::from_utf8(decoded).ok()?;
    let name = decoded.rsplit(['/', '\\']).next()?;
    (!name.is_empty()).then(|| name.to_string())
}

fn empty_response(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .body(Vec::new())
        .expect("empty response is always valid")
}

/// Handler for the `artwork://` custom protocol. Serves validated artwork
/// files from the app data artwork directory.
pub fn serve_artwork(app: &AppHandle, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return empty_response(StatusCode::METHOD_NOT_ALLOWED);
    }

    let Some(file_name) = requested_file_name(request.uri().path()) else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    if !is_managed_artwork_file_name(&file_name) {
        return empty_response(StatusCode::NOT_FOUND);
    }

    let Ok(data_dir) = app.path().app_data_dir() else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let path = data_dir.join(ARTWORK_DIR_NAME).join(&file_name);
    let Ok(bytes) = fs::read(&path) else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let Some((mime_type, _)) = validate_artwork_image(&bytes) else {
        return empty_response(StatusCode::NOT_FOUND);
    };

    let body = if request.method() == Method::HEAD {
        Vec::new()
    } else {
        bytes
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_type)
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .body(body)
        .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    const PNG_BYTES: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];

    const JPEG_BYTES: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "my-music-player-artwork-{}-{name}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stores_content_addressed_images_once() {
        let dir = TestDir::new("store");
        let artwork_dir = dir.path().join(ARTWORK_DIR_NAME);

        let first = store_image(&artwork_dir, PNG_BYTES).expect("store png");
        let second = store_image(&artwork_dir, PNG_BYTES).expect("store png again");
        assert_eq!(first, second);
        assert!(first.ends_with(".png"));
        assert!(is_managed_artwork_file_name(&first));
        assert!(artwork_dir.join(&first).is_file());

        let jpeg = store_image(&artwork_dir, JPEG_BYTES).expect("store jpeg");
        assert!(jpeg.ends_with(".jpg"));
        assert_ne!(first, jpeg);

        let entries: Vec<_> = fs::read_dir(&artwork_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(entries.len(), 2);

        assert!(store_image(&artwork_dir, b"garbage").is_none());
        assert!(store_image(&artwork_dir, &[]).is_none());
    }

    #[test]
    fn validates_managed_file_names() {
        assert!(is_managed_artwork_file_name(
            "0123456789abcdef0123456789abcdef.png"
        ));
        assert!(is_managed_artwork_file_name(
            "0123456789abcdef0123456789abcdef.jpg"
        ));
        assert!(!is_managed_artwork_file_name("../cover.png"));
        assert!(!is_managed_artwork_file_name("cover.png"));
        assert!(!is_managed_artwork_file_name(
            "0123456789ABCDEF0123456789abcdef.png"
        ));
        assert!(!is_managed_artwork_file_name(
            "0123456789abcdef0123456789abcdef.svg"
        ));
        assert!(!is_managed_artwork_file_name(""));
    }

    #[test]
    fn extracts_safe_file_name_from_request_path() {
        let encoded = "%2Fhome%2Fuser%2Fartwork%2F0123456789abcdef0123456789abcdef.png";
        assert_eq!(
            requested_file_name(&format!("/{encoded}")).as_deref(),
            Some("0123456789abcdef0123456789abcdef.png")
        );
        assert_eq!(
            requested_file_name("/hash.jpg").as_deref(),
            Some("hash.jpg")
        );
        assert_eq!(requested_file_name("/"), None);
        assert_eq!(requested_file_name(""), None);
        assert_eq!(requested_file_name("/%zz.jpg"), None);
    }
}
