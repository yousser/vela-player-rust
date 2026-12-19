//! Reads the length of MP4 and MOV files from their movie header. This needs no libVLC, so the
//! library can fill in durations in a background thread. Other formats show no duration yet.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Finds the first box of the given type between `start` and `end`. Returns its payload range.
fn find_box(f: &mut File, start: u64, end: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    let mut pos = start;
    while pos + 8 <= end {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 8];
        f.read_exact(&mut head).ok()?;
        let mut size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
        let mut header = 8u64;
        if size == 1 {
            let mut big = [0u8; 8];
            f.read_exact(&mut big).ok()?;
            size = u64::from_be_bytes(big);
            header = 16;
        } else if size == 0 {
            size = end - pos;
        }
        if size < header {
            return None;
        }
        let box_end = pos.saturating_add(size).min(end);
        if &head[4..8] == kind {
            return Some((pos + header, box_end));
        }
        pos = box_end;
    }
    None
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3], b[i + 4], b[i + 5], b[i + 6], b[i + 7]])
}

/// True for the extensions whose header this module reads. Other containers, even if they
/// happen to contain MP4 data, are left to libVLC.
pub fn is_mp4_family(path: &Path) -> bool {
    matches!(
        path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref(),
        Some("mp4") | Some("m4v") | Some("mov")
    )
}

/// Length in milliseconds, or None when the file has no readable movie header.
pub fn mp4_duration_ms(path: &Path) -> Option<i64> {
    if !is_mp4_family(path) {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (moov_start, moov_end) = find_box(&mut f, 0, len, b"moov")?;
    let (start, end) = find_box(&mut f, moov_start, moov_end, b"mvhd")?;
    let want = (end - start).min(32) as usize;
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = vec![0u8; want];
    f.read_exact(&mut buf).ok()?;
    let (timescale, duration) = match *buf.first()? {
        0 if buf.len() >= 20 => (u32_at(&buf, 12) as u64, u32_at(&buf, 16) as u64),
        1 if buf.len() >= 32 => (u32_at(&buf, 20) as u64, u64_at(&buf, 24)),
        _ => return None,
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    Some((duration.saturating_mul(1000) / timescale) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_version_zero_movie_header() {
        // mvhd: version 0, flags, creation, modification, timescale 1000, duration 8000.
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&8000u32.to_be_bytes());
        let mut mvhd_box = ((8 + mvhd.len()) as u32).to_be_bytes().to_vec();
        mvhd_box.extend_from_slice(b"mvhd");
        mvhd_box.extend_from_slice(&mvhd);
        let mut bytes = ((8 + mvhd_box.len()) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(b"moov");
        bytes.extend_from_slice(&mvhd_box);
        let path = std::env::temp_dir().join(format!("vela-mvhd-test-{}.mp4", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let got = mp4_duration_ms(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(got, Some(8000));
    }

    #[test]
    fn other_extensions_skip_the_header_read() {
        assert!(is_mp4_family(Path::new("a/Movie.MP4")));
        assert!(is_mp4_family(Path::new("clip.mov")));
        assert!(!is_mp4_family(Path::new("clip.mkv")));
        let mut bytes = ((8 + 8 + 100) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(b"moov");
        bytes.extend_from_slice(&((8 + 100) as u32).to_be_bytes());
        bytes.extend_from_slice(b"mvhd");
        bytes.extend_from_slice(&[0u8; 100]);
        let path = std::env::temp_dir().join(format!("vela-mkv-test-{}.mkv", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let got = mp4_duration_ms(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(got, None);
    }

    #[test]
    fn missing_file_has_no_duration() {
        assert_eq!(mp4_duration_ms(Path::new("does-not-exist.mp4")), None);
    }
}
