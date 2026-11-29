//! Small JPEG previews of stored photos, for the web UI.
//!
//! Made on request and never written to disk: a cache would keep copies of
//! photos after `castle remove`. JPEGs, nearly all photos, are decoded at a
//! reduced size (the decoder's scaled IDCT skips up to 7/8 of the work), so
//! a preview of a 12-megapixel photo takes milliseconds. Other formats are
//! decoded in full. The EXIF orientation is applied, since the preview
//! carries no EXIF of its own.
//!
//! Every step is bounded by `MAX_DECODE_BYTES`, checked before the memory is
//! asked for, since several previews are made at once.

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader, Limits, RgbImage, RgbaImage};

/// Longest edge of a preview, in pixels: sharp at twice the size it is shown.
pub const MAX_EDGE: u32 = 320;
const QUALITY: u8 = 80;
/// Bounds the memory one preview may use: what a decoder allocates, and the
/// file itself, which some decoders read whole.
const MAX_DECODE_BYTES: u64 = 256 << 20;
/// A JPEG's EXIF segment comes right after its start; it is at most 64 KiB.
const JPEG_EXIF_WINDOW: u64 = 256 << 10;

/// Whether `thumbnail` can read this type. HEIC and RAW need other decoders.
/// The web UI keeps the same list (`hasThumbnail` in frontend/src/api.ts).
fn supports(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/tiff" | "image/bmp"
    )
}

/// A preview of the image at `path`, as JPEG, at most `MAX_EDGE` on each side.
/// The type is read from the file, as `castle ingest` does, so this needs no
/// index.
pub fn thumbnail(path: &Path) -> Result<Vec<u8>> {
    let mut head = Vec::new();
    File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .take(8192)
        .read_to_end(&mut head)?;
    // RAW first, as `extract` does: most look like TIFF to `infer`.
    let mime = crate::raw::sniff(&head)
        .or_else(|| infer::get(&head).map(|t| t.mime_type()))
        .unwrap_or("unknown");
    if !supports(mime) {
        bail!("no preview for {mime}");
    }
    let size = std::fs::metadata(path)
        .with_context(|| format!("reading {}", path.display()))?
        .len();
    if size > MAX_DECODE_BYTES {
        bail!("too large for a preview ({size} bytes)");
    }
    let (img, orientation) = match mime {
        "image/jpeg" => match decode_jpeg_scaled(path)? {
            Some(img) => (img, jpeg_orientation(path)),
            // Rare pixel formats and damaged files, which the full decoder
            // knows better or forgives.
            None => decode_full(path)?,
        },
        _ => decode_full(path)?,
    };
    let mut img = shrink(img);
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    encode(&img)
}

/// Decode a JPEG at the smallest scale at least `MAX_EDGE` on each side.
/// Fails for a JPEG too large to decode within the memory limit; None for
/// one the full decoder should try instead: pixel formats other than RGB and
/// 8-bit gray, and data this decoder rejects.
fn decode_jpeg_scaled(path: &Path) -> Result<Option<DynamicImage>> {
    use jpeg_decoder::{CodingProcess, PixelFormat};

    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut decoder = jpeg_decoder::Decoder::new(BufReader::new(file));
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

/// The EXIF orientation of a JPEG, if other than upright. Reads only the
/// start of the file, where the EXIF segment is.
fn jpeg_orientation(path: &Path) -> Option<Orientation> {
    let mut head = Vec::new();
    File::open(path)
        .ok()?
        .take(JPEG_EXIF_WINDOW)
        .read_to_end(&mut head)
        .ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(head))
        .ok()?;
    let value = exif
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
        .value
        .get_uint(0)?;
    Orientation::from_exif(u8::try_from(value).ok()?).filter(|o| *o != Orientation::NoTransforms)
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
        assert_eq!(decode_jpeg_scaled(&path).unwrap().map(|_| ()), None);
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
        assert_eq!(jpeg_orientation(&path), Some(Orientation::Rotate90));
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

        // RAW files that `infer` takes for TIFF: not decoded as TIFF.
        use crate::raw::tests::{V, tiff};
        let nef = dir.join("photo");
        let ifd0 = vec![
            (0x010f, V::Ascii("NIKON CORPORATION")),
            (0x014a, V::Long(0)),
        ];
        std::fs::write(&nef, tiff(false, 42, &[], ifd0, vec![], vec![])).unwrap();
        let err = thumbnail(&nef).unwrap_err().to_string();
        assert!(err.contains("no preview for image/x-nikon-nef"), "{err}");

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
}
