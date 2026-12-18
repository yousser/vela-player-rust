//! Finds playable media files in the folders the user added.

use std::fs;
use std::path::{Path, PathBuf};

pub const MEDIA_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "webm", "m4v", "wmv", "flv", "ts", "mpg", "mpeg", "3gp", "mp3", "flac", "wav", "ogg", "m4a", "aac", "opus", "wma",
];

const MAX_FILES: usize = 5000;
const MAX_DEPTH: usize = 8;

pub fn is_media(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let e = e.to_ascii_lowercase();
            MEDIA_EXTS.contains(&e.as_str())
        })
        .unwrap_or(false)
}

/// Walks each folder (skipping hidden entries and symlinks) and returns the
/// media files, sorted by path and without duplicates.
pub fn scan(folders: &[String]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in folders {
        walk(Path::new(folder), 0, &mut found);
        if found.len() >= MAX_FILES {
            break;
        }
    }
    found.sort();
    found.dedup();
    found.truncate(MAX_FILES);
    found
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            walk(&path, depth + 1, out);
        } else if file_type.is_file() && is_media(&path) {
            out.push(path);
        }
    }
}

/// The full file name with extension, as shown on library cards.
pub fn title_of(path: &Path) -> String {
    path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn folder_of(path: &Path) -> String {
    path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_check_ignores_case() {
        assert!(is_media(Path::new("Movie.MKV")));
        assert!(is_media(Path::new("song.flac")));
        assert!(!is_media(Path::new("notes.txt")));
        assert!(!is_media(Path::new("noext")));
    }

    #[test]
    fn scan_finds_nested_media_only() {
        let dir = std::env::temp_dir().join(format!("vela-scan-test-{}", std::process::id()));
        let nested = dir.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(dir.join("a.mp4"), b"x").unwrap();
        fs::write(nested.join("b.mp3"), b"x").unwrap();
        fs::write(nested.join("c.txt"), b"x").unwrap();
        fs::write(dir.join(".hidden.mp4"), b"x").unwrap();
        let found = scan(&[dir.to_string_lossy().into_owned()]);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(found.len(), 2);
        assert_eq!(title_of(&found[0]), "a.mp4");
    }
}
