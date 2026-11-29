//! Small JPEG previews of stored photos and videos, for the web UI.
//!
//! Made on request and never written to disk: a cache would keep copies of
//! photos after `castle remove`. JPEGs, nearly all photos, are decoded at a
//! reduced size (the decoder's scaled IDCT skips up to 7/8 of the work), so
//! a preview of a 12-megapixel photo takes milliseconds. Other formats are
//! decoded in full. The EXIF orientation is applied, since the preview
//! carries no EXIF of its own.
//!
//! - Camera RAW files: the largest JPEG the camera embedded in the file.
//! - HEIC, AVIF and videos: a frame decoded by `ffmpeg`, piped to castle
//!   uncompressed (PPM), never through a file. Videos show the frame at 1 s,
//!   or the first one if shorter.
//!
//! Every step in castle is bounded by `MAX_DECODE_BYTES`, checked before the
//! memory is asked for, since several previews are made at once.

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use image::metadata::Orientation;
use image::{
    DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage, RgbaImage,
};

use crate::extract;
use crate::tools::{self, FFMPEG};

/// Longest edge of a preview, in pixels: sharp at twice the size it is shown.
pub const MAX_EDGE: u32 = 320;
const QUALITY: u8 = 80;
/// Bounds the memory one preview may use: what a decoder allocates, and the
/// file itself, which some decoders read whole.
const MAX_DECODE_BYTES: u64 = 256 << 20;
/// A JPEG's EXIF segment comes right after its start; it is at most 64 KiB.
const JPEG_EXIF_WINDOW: u64 = 256 << 10;
/// A preview that takes longer is not worth waiting for in a browser.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(30);
/// A HEIF file's item list is in its `meta` box, at the start.
const HEIF_META_WINDOW: u64 = 64 << 10;
/// Embedded JPEGs tried, largest first, before giving up on a RAW file.
const MAX_EMBEDDED_TRIES: usize = 4;

/// How a preview of a type is made.
#[derive(Debug)]
enum Source {
    /// Decoded by the `image` crate.
    Image,
    /// TIFF, or a TIFF-based RAW file (NEF, ARW, DNG, PEF): the image itself
    /// when it is large enough, else the largest embedded JPEG.
    Tiff,
    /// Camera RAW: the largest JPEG embedded in the file.
    Raw,
    /// A frame decoded by ffmpeg, read as this demuxer (never guessed, so a
    /// file can only be read the way its type says).
    Ffmpeg { demuxer: &'static str, video: bool },
}

const fn ffmpeg(demuxer: &'static str, video: bool) -> Source {
    Source::Ffmpeg { demuxer, video }
}

/// The types `thumbnail` makes previews of, and how.
/// The web UI keeps the same list (`PREVIEW_TYPES` in frontend/src/api.ts).
const TYPES: &[(&str, Source)] = &[
    ("image/jpeg", Source::Image),
    ("image/png", Source::Image),
    ("image/gif", Source::Image),
    ("image/webp", Source::Image),
    ("image/bmp", Source::Image),
    ("image/tiff", Source::Tiff),
    ("image/x-nikon-nef", Source::Tiff),
    ("image/x-sony-arw", Source::Tiff),
    ("image/x-pentax-pef", Source::Tiff),
    ("image/x-samsung-srw", Source::Tiff),
    ("image/x-adobe-dng", Source::Tiff),
    ("image/x-canon-cr2", Source::Raw),
    ("image/x-canon-cr3", Source::Raw),
    ("image/x-fuji-raf", Source::Raw),
    ("image/x-olympus-orf", Source::Raw),
    ("image/x-panasonic-rw2", Source::Raw),
    ("image/heif", ffmpeg("mov", false)),
    ("image/avif", ffmpeg("mov", false)),
    ("video/mp4", ffmpeg("mov", true)),
    ("video/x-m4v", ffmpeg("mov", true)),
    ("video/quicktime", ffmpeg("mov", true)),
    ("video/3gpp", ffmpeg("mov", true)),
    ("video/3gpp2", ffmpeg("mov", true)),
    ("video/x-matroska", ffmpeg("matroska", true)),
    ("video/webm", ffmpeg("matroska", true)),
    ("video/x-msvideo", ffmpeg("avi", true)),
    ("video/x-ms-wmv", ffmpeg("asf", true)),
    ("video/mpeg", ffmpeg("mpeg", true)),
    ("video/x-flv", ffmpeg("flv", true)),
];

fn source(mime: &str) -> Option<&'static Source> {
    TYPES.iter().find(|(m, _)| *m == mime).map(|(_, s)| s)
}

/// A preview of the photo or video at `path`, as JPEG, at most `MAX_EDGE` on
/// each side. The type is read from the file, as `castle ingest` does, so
/// this needs no index.
pub fn thumbnail(path: &Path) -> Result<Vec<u8>> {
    let mut head = Vec::new();
    File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .take(extract::SNIFF_LEN)
        .read_to_end(&mut head)?;
    let mime = extract::sniff(&head).unwrap_or_else(|| "unknown".into());
    let Some(source) = source(&mime) else {
        bail!("no preview for {mime}");
    };
    let (img, orientation) = match source {
        // ffmpeg reads videos as it goes; its frame is bounded below.
        &Source::Ffmpeg { demuxer, video } => (ffmpeg_frame(path, demuxer, video)?, None),
        _ => {
            let size = std::fs::metadata(path)
                .with_context(|| format!("reading {}", path.display()))?
                .len();
            if size > MAX_DECODE_BYTES {
                bail!("too large for a preview ({size} bytes)");
            }
            match source {
                Source::Raw => raw_preview(path)?,
                Source::Tiff => tiff_preview(path)?,
                _ if mime == "image/jpeg" => match decode_jpeg_scaled(open(path)?)? {
                    Some(img) => (img, jpeg_orientation(&read_head(path, JPEG_EXIF_WINDOW))),
                    // Rare pixel formats and damaged files, which the full
                    // decoder knows better or forgives.
                    None => decode_full(path)?,
                },
                _ => decode_full(path)?,
            }
        }
    };
    let mut img = shrink(img);
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    encode(&img)
}

fn open(path: &Path) -> Result<BufReader<File>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(BufReader::new(file))
}

/// The first `limit` bytes of a file, or what could be read of them.
fn read_head(path: &Path, limit: u64) -> Vec<u8> {
    let mut head = Vec::new();
    if let Ok(f) = File::open(path) {
        let _ = f.take(limit).read_to_end(&mut head);
    }
    head
}

/// A TIFF's own image, unless it is smaller than a preview: then it is most
/// likely the thumbnail of a RAW file (NEF and DNG keep one up front), and
/// the larger JPEG embedded in the file is better. A TIFF that cannot be
/// decoded (the raw sensor data of a DNG, say) gets the embedded JPEG too.
fn tiff_preview(path: &Path) -> Result<(DynamicImage, Option<Orientation>)> {
    let small = ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .into_dimensions()
        .is_ok_and(|(w, h)| w.max(h) < MAX_EDGE);
    if small {
        return raw_preview(path).or_else(|_| decode_full(path));
    }
    decode_full(path).or_else(|e| raw_preview(path).map_err(|_| e))
}

/// The largest JPEG embedded in a camera RAW file, which nearly every camera
/// writes: a full-size or screen-size rendering of the photo. Its
/// orientation is the RAW file's, else the JPEG's own.
fn raw_preview(path: &Path) -> Result<(DynamicImage, Option<Orientation>)> {
    // Bounded by MAX_DECODE_BYTES, checked by the caller.
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    for start in embedded_jpegs(&data).into_iter().take(MAX_EMBEDDED_TRIES) {
        let jpeg = &data[start..];
        let img = match decode_jpeg_scaled(jpeg) {
            Ok(Some(img)) => img,
            Ok(None) => match decode_jpeg_full(jpeg) {
                Ok(img) => img,
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        let window = jpeg.len().min(JPEG_EXIF_WINDOW as usize);
        let orientation = tiff_orientation(&data).or_else(|| jpeg_orientation(&jpeg[..window]));
        return Ok((img, orientation));
    }
    bail!("no embedded preview found")
}

/// Where the lossy JPEGs embedded in `data` start, largest first. Found by
/// their start marker and checked by reading their header, which works the
/// same in every RAW format: TIFF-based ones, CR3, RAF. Lossless JPEGs are
/// the raw sensor data of CR2 and DNG files, not a picture.
fn embedded_jpegs(data: &[u8]) -> Vec<usize> {
    let mut found: Vec<(u64, usize)> = memchr::memmem::find_iter(data, b"\xFF\xD8\xFF")
        .filter_map(|start| {
            let mut decoder = jpeg_decoder::Decoder::new(&data[start..]);
            decoder.read_info().ok()?;
            let info = decoder.info()?;
            (info.coding_process != jpeg_decoder::CodingProcess::Lossless)
                .then(|| (u64::from(info.width) * u64::from(info.height), start))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.into_iter().map(|(_, start)| start).collect()
}

/// The orientation tag of a TIFF-like file's first IFD, if other than
/// upright: TIFF, and RAW formats built on it (CR2, NEF, ARW, DNG, ORF, RW2),
/// whatever their magic number.
fn tiff_orientation(data: &[u8]) -> Option<Orientation> {
    let le = match data.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b: [u8; 2] = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let entries = u16_at(ifd)?;
    let entry = (0..usize::from(entries))
        .map(|i| ifd + 2 + 12 * i)
        .find(|&at| u16_at(at) == Some(0x0112))?;
    // A SHORT, as the standard says; its value is in the entry itself.
    if u16_at(entry + 2)? != 3 {
        return None;
    }
    let value = u16_at(entry + 8)?;
    Orientation::from_exif(u8::try_from(value).ok()?).filter(|o| *o != Orientation::NoTransforms)
}

/// A frame of a video, HEIC or AVIF file, decoded by ffmpeg, upright: ffmpeg
/// applies the rotation the file asks for.
fn ffmpeg_frame(path: &Path, demuxer: &str, video: bool) -> Result<DynamicImage> {
    let exe = FFMPEG.path().context("needs ffmpeg")?;
    let run = |seek: bool, map: Option<&str>| -> Result<Vec<u8>> {
        let mut cmd = Command::new(exe);
        cmd.args(["-nostdin", "-v", "quiet"])
            // Local files only, and only the type castle found: no network,
            // and a file is never read as a playlist of others.
            .args(["-protocol_whitelist", "file", "-f", demuxer]);
        if seek {
            cmd.args(["-ss", "1"]);
        }
        cmd.arg("-i").arg(path);
        if let Some(map) = map {
            cmd.args(["-map", map]);
        }
        cmd.args([
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "image2pipe",
            "-c:v",
            "ppm",
            "-",
        ]);
        let out = tools::capture_bytes(cmd, "ffmpeg", path, MAX_DECODE_BYTES, FFMPEG_TIMEOUT)
            .context("could not run ffmpeg")?;
        if out.truncated {
            bail!("frame too large for a preview");
        }
        if !out.success {
            bail!("ffmpeg could not decode it");
        }
        Ok(out.stdout)
    };
    let frame = if video {
        match run(true, None)? {
            // Shorter than the seek: its first frame.
            f if f.is_empty() => run(false, None)?,
            f => f,
        }
    } else {
        // Phones tile their photos: since 8.1, ffmpeg puts the tiles
        // together, as the output of its first stream group.
        match run(false, Some("[0:g:0]")) {
            Ok(f) if !f.is_empty() => f,
            // Older ffmpeg sees every tile on its own. Never show one of them.
            _ if has_grid(&read_head(path, HEIF_META_WINDOW)) => {
                bail!("ffmpeg 8.1 or later needed for tiled photos")
            }
            _ => run(false, None)?,
        }
    };
    if frame.is_empty() {
        bail!("ffmpeg found no picture");
    }
    from_ppm(frame).map(DynamicImage::from)
}

/// Whether a HEIF file (HEIC, AVIF) has a grid item: tiles put together.
/// Items are declared in `infe` boxes near the start (`HEIF_META_WINDOW`).
fn has_grid(head: &[u8]) -> bool {
    memchr::memmem::find_iter(head, b"infe").any(|at| {
        // Version 2 has a 2-byte item ID, version 3 a 4-byte one; then the
        // protection index (2 bytes) and the item type.
        let item_type = match head.get(at + 4) {
            Some(2) => at + 12,
            Some(3) => at + 14,
            _ => return false,
        };
        head.get(item_type..item_type + 4) == Some(b"grid")
    })
}

/// An 8-bit binary PPM (`P6 <width> <height> 255`, then RGB samples), as
/// ffmpeg writes it, without copying the samples.
fn from_ppm(mut buf: Vec<u8>) -> Result<RgbImage> {
    let mut fields = [0u64; 3];
    let mut at = 0;
    for i in 0..4 {
        while buf.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let len = buf[at..]
            .iter()
            .position(u8::is_ascii_whitespace)
            .context("PPM header cut short")?;
        let field = &buf[at..at + len];
        if i == 0 {
            if field != b"P6" {
                bail!("not a binary PPM");
            }
        } else {
            fields[i - 1] = std::str::from_utf8(field)?.parse()?;
        }
        // One whitespace byte ends each field, the last before the samples.
        at += len + 1;
    }
    let [w, h, max] = fields;
    if max != 255 {
        bail!("PPM with {max} levels per sample");
    }
    if (buf.len() - at) as u64 != w * h * 3 {
        bail!("PPM of {w}x{h} has {} bytes of samples", buf.len() - at);
    }
    buf.drain(..at);
    RgbImage::from_raw(u32::try_from(w)?, u32::try_from(h)?, buf).context("PPM samples")
}

/// Decode a JPEG at the smallest scale at least `MAX_EDGE` on each side.
/// Fails for a JPEG too large to decode within the memory limit; None for
/// one the full decoder should try instead: pixel formats other than RGB and
/// 8-bit gray, and data this decoder rejects.
fn decode_jpeg_scaled(reader: impl Read) -> Result<Option<DynamicImage>> {
    use jpeg_decoder::{CodingProcess, PixelFormat};

    let mut decoder = jpeg_decoder::Decoder::new(reader);
    decoder.set_max_decoding_buffer_size(MAX_DECODE_BYTES as usize);
    decoder.read_info()?;
    let info = decoder.info().context("JPEG without a frame")?;
    // Progressive and lossless JPEGs keep every coefficient of the full-size
    // image while decoding, whatever the output scale: two bytes per sample.
    let components: u64 = match info.pixel_format {
        PixelFormat::L8 | PixelFormat::L16 => 1,
        PixelFormat::RGB24 => 3,
        PixelFormat::CMYK32 => 4,
    };
    let full = u64::from(info.width) * u64::from(info.height) * components * 2;
    if info.coding_process != CodingProcess::DctSequential && full > MAX_DECODE_BYTES {
        bail!(
            "{}x{} {:?} JPEG is too large for a preview",
            info.width,
            info.height,
            info.coding_process
        );
    }
    if !matches!(info.pixel_format, PixelFormat::RGB24 | PixelFormat::L8) {
        return Ok(None);
    }

    let edge = MAX_EDGE as u16;
    let pixels = match decoder.scale(edge, edge).and_then(|_| decoder.decode()) {
        Ok(pixels) => pixels,
        Err(_) => return Ok(None),
    };
    let Some(info) = decoder.info() else {
        return Ok(None);
    };
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    Ok(match info.pixel_format {
        PixelFormat::RGB24 => RgbImage::from_raw(w, h, pixels).map(DynamicImage::from),
        _ => GrayImage::from_raw(w, h, pixels).map(DynamicImage::from),
    })
}

/// Decode in full, within the memory limit, and read the orientation with
/// the format's own decoder (which reads only the tags, unlike reading the
/// EXIF of a TIFF, which is the whole file).
fn decode_full(path: &Path) -> Result<(DynamicImage, Option<Orientation>)> {
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder
        .orientation()
        .ok()
        .filter(|o| *o != Orientation::NoTransforms);
    Ok((DynamicImage::from_decoder(decoder)?, orientation))
}

/// The EXIF orientation of a JPEG, if other than upright, from the start
/// of the file (`JPEG_EXIF_WINDOW`), where the EXIF segment is.
fn jpeg_orientation(head: &[u8]) -> Option<Orientation> {
    let exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(head))
        .ok()?;
    let value = exif
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
        .value
        .get_uint(0)?;
    Orientation::from_exif(u8::try_from(value).ok()?).filter(|o| *o != Orientation::NoTransforms)
}

/// A JPEG in memory, decoded in full within the memory limit.
fn decode_jpeg_full(jpeg: &[u8]) -> Result<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Ok(reader.decode()?)
}

/// At most `MAX_EDGE` on each side (never enlarged), without transparency.
/// Transparent pixels are composited onto white. Their colors must not bleed
/// into visible edges while resizing, so the resize works on premultiplied
/// values, in place: no second full-size copy.
fn shrink(img: DynamicImage) -> DynamicImage {
    let fits = img.width() <= MAX_EDGE && img.height() <= MAX_EDGE;
    if !img.color().has_alpha() {
        return if fits {
            img
        } else {
            img.thumbnail(MAX_EDGE, MAX_EDGE)
        };
    }
    let mut rgba = img.into_rgba8();
    for px in rgba.pixels_mut() {
        let a = u16::from(px[3]);
        for c in 0..3 {
            px[c] = ((u16::from(px[c]) * a + 127) / 255) as u8;
        }
    }
    let rgba: RgbaImage = if fits {
        rgba
    } else {
        let (w, h) = fit(rgba.width(), rgba.height());
        image::imageops::thumbnail(&rgba, w, h)
    };
    // Premultiplied over white: color + (1 - alpha) * white.
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (out, px) in rgb.pixels_mut().zip(rgba.pixels()) {
        for c in 0..3 {
            out[c] = (u16::from(px[c]) + 255 - u16::from(px[3])).min(255) as u8;
        }
    }
    DynamicImage::from(rgb)
}

/// The size within `MAX_EDGE` × `MAX_EDGE` with the same aspect ratio.
fn fit(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (u64::from(w), u64::from(h));
    let edge = u64::from(MAX_EDGE);
    let (nw, nh) = if w >= h {
        (edge, (h * edge + w / 2) / w)
    } else {
        ((w * edge + h / 2) / h, edge)
    };
    (nw.max(1) as u32, nh.max(1) as u32)
}

fn encode(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&img.to_rgb8())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_dir;
    use image::ImageFormat;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, _| image::Rgb([(x % 256) as u8, 80, 160]));
        let mut out = Cursor::new(Vec::new());
        DynamicImage::from(img)
            .write_to(&mut out, ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    /// The same JPEG with an EXIF segment that says: rotate 90° clockwise.
    fn with_orientation_6(jpeg: &[u8]) -> Vec<u8> {
        // TIFF, little-endian: one IFD with one SHORT entry, Orientation = 6.
        let tiff: [u8; 26] = [
            b'I', b'I', 42, 0, 8, 0, 0, 0, // header, IFD at 8
            1, 0, // one entry
            0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, // Orientation, SHORT, 1, 6
            0, 0, 0, 0, // no next IFD
        ];
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let len = (app1.len() + 2) as u16;
        let mut out = jpeg[..2].to_vec(); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn size_of(preview: &[u8]) -> (u32, u32) {
        let img = image::load_from_memory_with_format(preview, ImageFormat::Jpeg).unwrap();
        (img.width(), img.height())
    }

    #[test]
    fn previews_fit_and_keep_the_aspect_ratio() {
        let dir = temp_dir("thumb-size");
        let path = dir.join("wide.jpg");
        std::fs::write(&path, jpeg(2000, 1000)).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (320, 160));

        // Already small: not enlarged.
        let small = dir.join("small.jpg");
        std::fs::write(&small, jpeg(100, 50)).unwrap();
        assert_eq!(size_of(&thumbnail(&small).unwrap()), (100, 50));
    }

    /// A progressive JPEG header for a `w`×`h` color image, and no image data.
    fn progressive_header(w: u16, h: u16) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xC2, 0, 17, 8];
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.push(3);
        for id in 1..=3 {
            out.extend_from_slice(&[id, 0x11, 0]);
        }
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    #[test]
    fn huge_progressive_jpegs_are_refused_before_decoding() {
        let dir = temp_dir("thumb-huge");
        let path = dir.join("huge.jpg");
        // 60000² × 3 samples × 2 bytes of coefficients: about 20 GiB.
        std::fs::write(&path, progressive_header(60000, 60000)).unwrap();
        let err = thumbnail(&path).unwrap_err();
        assert!(
            err.to_string().contains("DctProgressive JPEG is too large"),
            "{err:#}"
        );
    }

    #[test]
    fn damaged_jpegs_fall_back_to_the_full_decoder() {
        let dir = temp_dir("thumb-damaged");
        let path = dir.join("cut.jpg");
        let whole = jpeg(800, 400);
        std::fs::write(&path, &whole[..whole.len() * 2 / 3]).unwrap();
        assert_eq!(
            decode_jpeg_scaled(open(&path).unwrap())
                .unwrap()
                .map(|_| ()),
            None
        );
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (320, 160));
    }

    #[test]
    fn fitting() {
        assert_eq!(fit(2000, 1000), (320, 160));
        assert_eq!(fit(1000, 2000), (160, 320));
        assert_eq!(fit(10000, 1), (320, 1));
    }

    #[test]
    fn previews_are_upright() {
        let dir = temp_dir("thumb-orientation");
        let path = dir.join("rotated.jpg");
        std::fs::write(&path, with_orientation_6(&jpeg(1000, 500))).unwrap();
        assert_eq!(
            jpeg_orientation(&read_head(&path, JPEG_EXIF_WINDOW)),
            Some(Orientation::Rotate90)
        );
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (160, 320));
    }

    #[test]
    fn transparent_png_and_unsupported_types() {
        let dir = temp_dir("thumb-png");
        let path = dir.join("clear.png");
        image::RgbaImage::from_pixel(640, 640, image::Rgba([0, 0, 0, 0]))
            .save(&path)
            .unwrap();
        let preview = thumbnail(&path).unwrap();
        let img = image::load_from_memory(&preview).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (320, 320));
        assert!(img.get_pixel(10, 10)[0] > 240, "flattened onto white");

        let text = dir.join("note.txt");
        std::fs::write(&text, "not an image").unwrap();
        assert!(
            thumbnail(&text)
                .unwrap_err()
                .to_string()
                .contains("no preview")
        );

        // White on transparent black: resizing must not darken the edge.
        let logo = dir.join("logo.png");
        RgbaImage::from_fn(640, 640, |x, _| {
            if x < 320 {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        })
        .save(&logo)
        .unwrap();
        let preview = image::load_from_memory(&thumbnail(&logo).unwrap())
            .unwrap()
            .to_rgb8();
        for x in [0, 100, 158, 159, 160, 161, 300] {
            let px = preview.get_pixel(x, 100);
            assert!(px.0.iter().all(|&c| c > 245), "{x}: {px:?}");
        }
        let broken = dir.join("broken.jpg");
        std::fs::write(&broken, b"\xFF\xD8 not really").unwrap();
        assert!(thumbnail(&broken).is_err());
    }

    /// A TIFF header and one IFD with the orientation tag only, as a RAW
    /// file starts: `magic` is 42 for TIFF, `RO` for ORF, and so on.
    fn tiff_ifd(magic: &[u8; 2], orientation: u16) -> Vec<u8> {
        let mut out = b"II".to_vec();
        out.extend_from_slice(magic);
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0]);
        out.extend_from_slice(&orientation.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        out
    }

    #[test]
    fn raw_files_show_their_largest_embedded_jpeg() {
        let dir = temp_dir("thumb-raw");
        // An ORF-like file: an IFD saying "rotate 90°", things that look like
        // JPEGs but are not, a small thumbnail and a large preview.
        let mut orf = tiff_ifd(b"RO", 6);
        orf.extend_from_slice(b"\xFF\xD8\xFF\xC3 lossless sensor data?");
        orf.extend_from_slice(&[0x5a; 100]);
        orf.extend_from_slice(b"\xFF\xD8\xFF\xFF\xFF");
        orf.extend(jpeg(160, 120));
        orf.extend_from_slice(&[0x5a; 100]);
        orf.extend(jpeg(1200, 600));
        orf.extend_from_slice(&[0x5a; 100]);
        let path = dir.join("photo.orf");
        std::fs::write(&path, &orf).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (160, 320));

        // CR3 is ISO media, not TIFF: the preview's own orientation counts.
        let mut cr3 = b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom".to_vec();
        cr3.extend_from_slice(&[0; 64]);
        cr3.extend(with_orientation_6(&jpeg(1000, 500)));
        let path = dir.join("photo.cr3");
        std::fs::write(&path, &cr3).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (160, 320));

        // A RAW file with no preview inside.
        let mut bare = tiff_ifd(b"RO", 1);
        bare.extend_from_slice(&[0x5a; 4096]);
        let path = dir.join("bare.orf");
        std::fs::write(&path, &bare).unwrap();
        let err = thumbnail(&path).unwrap_err();
        assert!(err.to_string().contains("no embedded preview"), "{err:#}");
    }

    #[test]
    fn tiffs_show_their_own_image_unless_it_is_a_raw_thumbnail() {
        let dir = temp_dir("thumb-tiff");
        let tiff = |w, h| {
            let mut out = Cursor::new(Vec::new());
            DynamicImage::from(RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30])))
                .write_to(&mut out, ImageFormat::Tiff)
                .unwrap();
            out.into_inner()
        };
        // A scan: its own image, whatever JPEG may follow.
        let mut scan = tiff(640, 480);
        scan.extend(jpeg(2000, 1000));
        let path = dir.join("scan.tif");
        std::fs::write(&path, &scan).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (320, 240));

        // Like a NEF or DNG: a tiny thumbnail first, the preview further in.
        let mut nef = tiff(160, 120);
        nef.extend(jpeg(2000, 1000));
        let path = dir.join("photo.nef");
        std::fs::write(&path, &nef).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (320, 160));

        // A small TIFF and nothing else: its own image.
        let path = dir.join("icon.tif");
        std::fs::write(&path, tiff(100, 50)).unwrap();
        assert_eq!(size_of(&thumbnail(&path).unwrap()), (100, 50));
    }

    #[test]
    fn tiff_orientation_of_any_magic() {
        assert_eq!(
            tiff_orientation(&tiff_ifd(&[42, 0], 6)),
            Some(Orientation::Rotate90)
        );
        assert_eq!(
            tiff_orientation(&tiff_ifd(b"U\0", 3)),
            Some(Orientation::Rotate180)
        );
        assert_eq!(tiff_orientation(&tiff_ifd(b"RO", 1)), None);
        let cut = tiff_ifd(b"RO", 6);
        for len in 0..cut.len() - 6 {
            assert_eq!(tiff_orientation(&cut[..len]), None, "{len}");
        }
        assert_eq!(tiff_orientation(b"\0\0\0\x18ftypcrx "), None);
    }

    #[test]
    fn ppm_parsing() {
        let mut ppm = b"P6\n2 1\n255\n".to_vec();
        ppm.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        let img = from_ppm(ppm.clone()).unwrap();
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(img.get_pixel(1, 0).0, [4, 5, 6]);
        ppm.pop();
        assert!(from_ppm(ppm).is_err(), "samples cut short");
        assert!(from_ppm(b"P5\n1 1\n255\n\0".to_vec()).is_err());
        assert!(from_ppm(b"P6\n1 1\n65535\n\0\0\0\0\0\0".to_vec()).is_err());
        assert!(from_ppm(b"P6\n1".to_vec()).is_err());
        assert!(from_ppm(Vec::new()).is_err());
    }

    #[test]
    fn the_web_ui_knows_the_same_types() {
        let api = include_str!("../frontend/src/api.ts");
        let start = api.find("const PREVIEW_TYPES").unwrap();
        let end = start + api[start..].find("]);").unwrap();
        let ui: Vec<&str> = api[start..end].split('\'').skip(1).step_by(2).collect();
        let ours: Vec<&str> = TYPES.iter().map(|(m, _)| *m).collect();
        assert_eq!(ui, ours);
    }

    /// Every RAW type extraction gives has a preview: TIFF-based ones the
    /// TIFF way (their own image, else the embedded JPEG).
    #[test]
    fn every_raw_type_has_a_preview() {
        for (mime, _) in crate::raw::TYPES {
            assert!(source(mime).is_some(), "{mime}");
        }
        assert!(matches!(source("image/x-nikon-nef"), Some(Source::Tiff)));
        assert!(matches!(source("image/x-adobe-dng"), Some(Source::Tiff)));
    }

    /// The installed ffmpeg's version as (major, minor); None if it says
    /// none (a build from git: new enough).
    fn ffmpeg_version() -> Option<(u32, u32)> {
        let out = Command::new(FFMPEG.path()?).arg("-version").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let version = text.split_whitespace().nth(2)?.trim_start_matches('n');
        let mut parts = version.split(|c: char| !c.is_ascii_digit());
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    }

    #[test]
    fn video_previews_when_ffmpeg_is_installed() {
        if !crate::video::tests::have_ffmpeg() {
            return;
        }
        let dir = temp_dir("thumb-video");
        // 0.1 s: shorter than the seek, so its first frame.
        let short = crate::video::tests::video_with(&dir, "short.mp4", &[]);
        assert_eq!(size_of(&thumbnail(&short).unwrap()), (176, 144));

        // 2 s, wide, played rotated by 90°: the preview is upright.
        let ffmpeg = FFMPEG.path().unwrap();
        let wide = dir.join("wide.mp4");
        let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
        assert!(ok(Command::new(ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .args(["testsrc=s=640x360:d=2", "-c:v", "mpeg4"])
            .arg(&wide)));
        assert_eq!(size_of(&thumbnail(&wide).unwrap()), (320, 180));
        let tall = dir.join("tall.mov");
        assert!(ok(Command::new(ffmpeg)
            .args(["-v", "error", "-y", "-display_rotation", "90", "-i"])
            .arg(&wide)
            .args(["-c", "copy"])
            .arg(&tall)));
        assert_eq!(size_of(&thumbnail(&tall).unwrap()), (180, 320));

        // Not a video after all.
        let fake = dir.join("fake.mp4");
        std::fs::write(
            &fake,
            b"\0\0\0\x18ftypisom\0\0\0\0isommp41 and then nothing",
        )
        .unwrap();
        assert!(thumbnail(&fake).is_err());
    }

    #[test]
    fn heic_previews_when_ffmpeg_can_read_them() {
        let dir = temp_dir("thumb-heic");
        // Generated gradients, made into HEIC with macOS `sips`: 1200x800 in
        // a grid of 512x512 tiles, as phones write HEIC, and 400x300 whole.
        let tiled = dir.join("tiled.heic");
        std::fs::write(&tiled, include_bytes!("../testdata/gradient-grid.heic")).unwrap();
        let whole = dir.join("whole.heic");
        std::fs::write(&whole, include_bytes!("../testdata/gradient-single.heic")).unwrap();
        assert!(has_grid(&std::fs::read(&tiled).unwrap()));
        assert!(!has_grid(&std::fs::read(&whole).unwrap()));

        if FFMPEG.path().is_none() {
            say!("ffmpeg not installed; skipping");
            return;
        }
        // ffmpeg reads HEIC since 7.1, and puts tiles together since 8.1.
        let version = ffmpeg_version();
        if version.is_some_and(|v| v < (7, 1)) {
            say!("ffmpeg {version:?} cannot read HEIC; skipping");
            assert!(thumbnail(&whole).is_err());
            return;
        }
        assert_eq!(size_of(&thumbnail(&whole).unwrap()), (320, 240));
        if version.is_some_and(|v| v < (8, 1)) {
            say!("ffmpeg {version:?} cannot put tiles together; skipping");
            let err = thumbnail(&tiled).unwrap_err();
            assert!(err.to_string().contains("ffmpeg 8.1"), "{err:#}");
            return;
        }
        let path = tiled;
        let preview = image::load_from_memory(&thumbnail(&path).unwrap())
            .unwrap()
            .to_rgb8();
        assert_eq!(preview.dimensions(), (320, 213));
        // Red on the left, blue on the right: the tiles are in place.
        let (left, right) = (preview.get_pixel(5, 100), preview.get_pixel(314, 100));
        assert!(left[0] > 150 && left[2] < 100, "{left:?}");
        assert!(right[2] > 150 && right[0] < 100, "{right:?}");
    }
}
