//! Small JPEG previews of stored photos, for the web UI.
//!
//! Made on request and never written to disk: a cache would keep copies of
//! photos after `castle remove`. JPEGs, nearly all photos, are decoded at a
//! reduced size (the decoder's scaled IDCT skips up to 7/8 of the work), so
//! a preview of a 12-megapixel photo takes milliseconds. Other formats are
//! decoded in full. The EXIF orientation is applied, since the preview
//! carries no EXIF of its own.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageReader, Limits, RgbImage};

/// Longest edge of a preview, in pixels: sharp at twice the size it is shown.
pub const MAX_EDGE: u32 = 320;
const QUALITY: u8 = 80;
/// Bounds the memory a hostile or broken file can make a decoder allocate.
const MAX_DECODE_BYTES: u64 = 256 << 20;

/// Whether `thumbnail` can read this type. HEIC and RAW need other decoders.
pub fn supports(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/tiff" | "image/bmp"
    )
}

/// A preview of the image at `path`, as JPEG, at most `MAX_EDGE` on each side.
pub fn thumbnail(path: &Path, mime: &str) -> Result<Vec<u8>> {
    if !supports(mime) {
        bail!("no preview for {mime}");
    }
    let mut img = match mime {
        "image/jpeg" => decode_jpeg_scaled(path).or_else(|_| decode_full(path))?,
        _ => decode_full(path)?,
    };
    // `thumbnail` would also enlarge a smaller image.
    if img.width() > MAX_EDGE || img.height() > MAX_EDGE {
        img = img.thumbnail(MAX_EDGE, MAX_EDGE);
    }
    if let Some(o) = orientation(path) {
        img.apply_orientation(o);
    }
    encode(img)
}

fn decode_jpeg_scaled(path: &Path) -> Result<DynamicImage> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut decoder = jpeg_decoder::Decoder::new(BufReader::new(file));
    decoder.set_max_decoding_buffer_size(MAX_DECODE_BYTES as usize);
    let edge = MAX_EDGE as u16;
    decoder.scale(edge, edge)?;
    let pixels = decoder.decode()?;
    let info = decoder.info().context("JPEG without a frame")?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let img = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            RgbImage::from_raw(w, h, pixels).map(DynamicImage::from)
        }
        jpeg_decoder::PixelFormat::L8 => GrayImage::from_raw(w, h, pixels).map(DynamicImage::from),
        // Rare; the full decoder knows their conventions.
        other => bail!("{other:?} JPEG"),
    };
    img.context("JPEG pixels do not match its size")
}

fn decode_full(path: &Path) -> Result<DynamicImage> {
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Ok(reader.decode()?)
}

/// The EXIF orientation, if the file has one other than upright.
fn orientation(path: &Path) -> Option<Orientation> {
    let file = File::open(path).ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()?;
    let value = exif
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
        .value
        .get_uint(0)?;
    Orientation::from_exif(u8::try_from(value).ok()?).filter(|o| *o != Orientation::NoTransforms)
}

/// JPEG, with transparency flattened onto white.
fn encode(img: DynamicImage) -> Result<Vec<u8>> {
    let rgb = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let mut rgb = RgbImage::new(rgba.width(), rgba.height());
        for (out, px) in rgb.pixels_mut().zip(rgba.pixels()) {
            let a = u16::from(px[3]);
            for c in 0..3 {
                out[c] = ((u16::from(px[c]) * a + 255 * (255 - a)) / 255) as u8;
            }
        }
        rgb
    } else {
        img.to_rgb8()
    };
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY).encode_image(&rgb)?;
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
        assert_eq!(
            size_of(&thumbnail(&path, "image/jpeg").unwrap()),
            (320, 160)
        );

        // Already small: not enlarged.
        let small = dir.join("small.jpg");
        std::fs::write(&small, jpeg(100, 50)).unwrap();
        assert_eq!(
            size_of(&thumbnail(&small, "image/jpeg").unwrap()),
            (100, 50)
        );
    }

    #[test]
    fn previews_are_upright() {
        let dir = temp_dir("thumb-orientation");
        let path = dir.join("rotated.jpg");
        std::fs::write(&path, with_orientation_6(&jpeg(1000, 500))).unwrap();
        assert_eq!(orientation(&path), Some(Orientation::Rotate90));
        assert_eq!(
            size_of(&thumbnail(&path, "image/jpeg").unwrap()),
            (160, 320)
        );
    }

    #[test]
    fn transparent_png_and_unsupported_types() {
        let dir = temp_dir("thumb-png");
        let path = dir.join("clear.png");
        image::RgbaImage::from_pixel(640, 640, image::Rgba([0, 0, 0, 0]))
            .save(&path)
            .unwrap();
        let preview = thumbnail(&path, "image/png").unwrap();
        let img = image::load_from_memory(&preview).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (320, 320));
        assert!(img.get_pixel(10, 10)[0] > 240, "flattened onto white");

        assert!(thumbnail(&path, "image/heic").is_err());
        let broken = dir.join("broken.jpg");
        std::fs::write(&broken, b"\xFF\xD8 not really").unwrap();
        assert!(thumbnail(&broken, "image/jpeg").is_err());
    }
}
