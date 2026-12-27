//! Optional on-disk thumbnail cache (build-new 52), stored as
//! JPEG under `data/cache/thumbs` inside the app folder. The key
//! covers path, size and mtime, so a replaced video is re-extracted.

use crate::thumbs::ThumbImage;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Size budget; pruning removes oldest files down to 80%.
static CAP: AtomicU64 = AtomicU64::new(500 * 1024 * 1024);

pub fn set_cap_mb(mb: f64) {
    CAP.store(mb.clamp(100.0, 500.0) as u64 * 1024 * 1024, Ordering::Relaxed);
}

pub fn cap_bytes() -> u64 {
    CAP.load(Ordering::Relaxed)
}
const PRUNE_EVERY: usize = 200;
static STORES: AtomicUsize = AtomicUsize::new(0);

fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Cache file for `video`; None when it cannot be stat'ed.
pub fn entry_path(dir: &Path, video: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(video).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let mut h = fnv1a(0xcbf2_9ce4_8422_2325, video.to_string_lossy().to_lowercase().as_bytes());
    h = fnv1a(h, &meta.len().to_le_bytes());
    h = fnv1a(h, &mtime.as_nanos().to_le_bytes());
    Some(dir.join(format!("{h:016x}.v3.jpg")))
}

pub fn load(file: &Path) -> Option<ThumbImage> {
    use zune_core::{colorspace::ColorSpace, options::DecoderOptions};
    let bytes = std::fs::read(file).ok()?;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::BGRA)
        .set_max_width(1024)
        .set_max_height(1024);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(&bytes[..], options);
    let mut bgra = dec.decode().ok()?;
    let (w, h) = dec.dimensions()?;
    if w == 0 || h == 0 || bgra.len() != w * h * 4 {
        return None;
    }
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Some(ThumbImage { width: w as u32, height: h as u32, bgra })
}

/// Best effort: any failure just means no cache entry.
pub fn store(file: &Path, img: &ThumbImage) {
    let (Ok(w), Ok(h)) = (u16::try_from(img.width), u16::try_from(img.height)) else { return };
    let Some(dir) = file.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 85);
    // build-new 54: optimized Huffman writes component-separated
    // scans that zune-jpeg 0.4 mis-decodes (block mosaic); keep
    // default interleaved tables. Cache ext bumped to .v3.jpg (build-new 56) so
    // possibly cross-written older entries are ignored once.
    if encoder
        .encode(&img.bgra, w, h, jpeg_encoder::ColorType::Bgra)
        .is_err()
    {
        return;
    }
    let tmp = file.with_extension(format!("tmp{}-{:?}", std::process::id(), std::thread::current().id()));
    if std::fs::write(&tmp, out).is_err() || std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    if STORES.fetch_add(1, Ordering::Relaxed) % PRUNE_EVERY == PRUNE_EVERY - 1 {
        prune(dir, cap_bytes());
    }
}

/// Delete oldest entries once the folder exceeds `cap`.
pub fn prune(dir: &Path, cap: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().ok(), m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= cap {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= cap / 5 * 4 {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_key_and_prune() {
        let dir = std::env::temp_dir().join(format!("gv-thumbcache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("a.mp4");
        std::fs::write(&video, b"x").unwrap();
        let cache = dir.join("thumbs");
        let file = entry_path(&cache, &video).unwrap();
        let mut px = Vec::new();
        for y in 0..576u32 { for x in 0..324u32 { px.extend_from_slice(&[((x/4)%256) as u8,((y/4)%256) as u8,(((x+y)/8)%256) as u8,255]); } }
        let img = ThumbImage { width: 324, height: 576, bgra: px };
        store(&file, &img);
        let back = load(&file).unwrap();
        assert_eq!((back.width, back.height), (324, 576));
        for (a, b) in back.bgra.iter().zip(&img.bgra) {
            assert!((*a as i16 - *b as i16).abs() <= 32);
        }
        std::fs::write(&video, b"xx").unwrap();
        assert_ne!(entry_path(&cache, &video).unwrap(), file);
        prune(&cache, 1);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
