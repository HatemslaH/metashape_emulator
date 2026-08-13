//! Helpers to collect image paths from folders / globs.

use std::path::{Path, PathBuf};

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "bmp", "webp", "jp2"];

pub fn list_images_in_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!("папка не найдена: {}", dir.display()));
    }
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let candidate = entry.path();
        if candidate.is_file() && is_image_path(&candidate) {
            matches.push(canonicalize_path(&candidate));
        }
    }
    matches.sort();
    if matches.is_empty() {
        return Err(format!("в папке нет изображений: {}", dir.display()));
    }
    Ok(matches)
}

pub fn library_dir(arg: &str) -> PathBuf {
    let path = PathBuf::from(arg.trim());
    if path.as_os_str().is_empty() {
        return PathBuf::from("out");
    }
    let looks_like_dir =
        arg.ends_with('/') || arg.ends_with('\\') || path.is_dir() || path.extension().is_none();
    if looks_like_dir {
        path
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|ok| ext.eq_ignore_ascii_case(ok))
        })
        .unwrap_or(false)
}

fn canonicalize_path(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(p) => strip_verbatim_prefix(p),
        Err(_) => path.to_path_buf(),
    }
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}
