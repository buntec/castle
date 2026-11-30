//! A made-up corpus for scale tests (`just scale`), written to a directory:
//! small JPEG photos with EXIF capture times, cameras and GPS positions,
//! resized and re-encoded variants of some of them (near-duplicates), exact
//! copies under other names, text files and PDFs with words to search for.
//!
//! Deterministic: the same `SEED` and `N` give the same bytes. Nothing in
//! it comes from real files.
//!
//! ```text
//! cargo run --release --example synth_corpus -- DIR N [SEED]
//! ```

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use rayon::prelude::*;

/// Cities the photos were "taken" near: (lat, lon). `find --near` targets.
const PLACES: &[(f64, f64)] = &[
    (48.8566, 2.3522),    // Paris
    (52.5200, 13.4050),   // Berlin
    (38.7223, -9.1393),   // Lisbon
    (40.7128, -74.0060),  // New York
    (35.6762, 139.6503),  // Tokyo
    (-33.8688, 151.2093), // Sydney
    (41.9028, 12.4964),   // Rome
    (51.5074, -0.1278),   // London
    (37.7749, -122.4194), // San Francisco
    (-22.9068, -43.1729), // Rio de Janeiro
    (64.1466, -21.9426),  // Reykjavik
    (1.3521, 103.8198),   // Singapore
];

const CAMERAS: &[(&str, &str)] = &[
    ("Canon", "EOS 5D"),
    ("NIKON CORPORATION", "NIKON D750"),
    ("Apple", "iPhone 12"),
    ("SONY", "ILCE-7M3"),
    ("FUJIFILM", "X-T3"),
];

/// Words for text files and PDFs. The rarer ones are what searches look for.
const WORDS: &[&str] = &[
    "the",
    "of",
    "and",
    "to",
    "in",
    "is",
    "that",
    "for",
    "it",
    "as",
    "was",
    "with",
    "on",
    "by",
    "invoice",
    "receipt",
    "letter",
    "contract",
    "meeting",
    "notes",
    "garden",
    "holiday",
    "recipe",
    "insurance",
    "warranty",
    "tax",
    "report",
    "budget",
    "summary",
    "minutes",
    "bicycle",
    "kitchen",
    "mountain",
    "river",
    "harbour",
    "school",
    "doctor",
    "appointment",
    "renewal",
    "statement",
];
const RARE: &[&str] = &["zephyrine", "quillwort", "marblewood", "ostracon"];

/// What one file of the corpus is.
#[derive(Clone, Copy)]
enum Item {
    Photo,
    /// A resized, re-encoded copy of photo `i`.
    Variant(u64),
    /// The same bytes as file `i`.
    Copy(u64),
    Text,
    Pdf,
}

/// splitmix64: a small, fast, deterministic generator.
struct Rng(u64);

impl Rng {
    fn new(seed: u64, i: u64) -> Rng {
        let mut r = Rng(seed ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        r.next();
        r
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn plan(seed: u64, i: u64) -> Item {
    let mut r = Rng::new(seed ^ 0xA5A5, i);
    let roll = r.below(1000);
    match roll {
        _ if i < 10 => Item::Photo,
        0..=29 => Item::Variant(nearest_photo(seed, r.below(i))),
        30..=49 => Item::Copy(r.below(i)),
        50..=119 => Item::Text,
        120..=149 => Item::Pdf,
        _ => Item::Photo,
    }
}

/// A photo at or before `i`, to make a variant of.
fn nearest_photo(seed: u64, mut i: u64) -> u64 {
    loop {
        if matches!(plan(seed, i), Item::Photo) || i == 0 {
            return i;
        }
        i -= 1;
    }
}

/// The picture of photo `i`: a few random low-frequency waves (what a
/// perceptual hash looks at, so photos differ there as real ones do) with
/// some blocks on top.
fn scene(seed: u64, i: u64, w: u32, h: u32) -> RgbImage {
    let mut r = Rng::new(seed, i);
    let base = [
        r.below(256) as f64,
        r.below(256) as f64,
        r.below(256) as f64,
    ];
    let waves: Vec<(f64, f64, f64, f64)> = (0..4)
        .map(|_| {
            let fx = r.below(5) as f64;
            let fy = r.below(5) as f64;
            let phase = r.unit() * std::f64::consts::TAU;
            let amp = 20.0 + r.unit() * 50.0;
            (fx, fy, phase, amp)
        })
        .collect();
    let mut img = RgbImage::from_fn(w, h, |x, y| {
        let (u, v) = (x as f64 / w as f64, y as f64 / h as f64);
        let l: f64 = waves
            .iter()
            .map(|(fx, fy, p, a)| a * (std::f64::consts::TAU * (fx * u + fy * v) + p).cos())
            .sum();
        let c = |b: f64| (b * 0.5 + 64.0 + l).clamp(0.0, 255.0) as u8;
        Rgb([c(base[0]), c(base[1]), c(base[2])])
    });
    for _ in 0..4 {
        let (bx, by) = (r.unit(), r.unit());
        let (bw, bh) = (0.1 + r.unit() * 0.4, 0.1 + r.unit() * 0.4);
        let c = Rgb([r.below(256) as u8, r.below(256) as u8, r.below(256) as u8]);
        let x0 = (bx * w as f64) as u32;
        let y0 = (by * h as f64) as u32;
        let x1 = (((bx + bw) * w as f64) as u32).min(w);
        let y1 = (((by + bh) * h as f64) as u32).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                img.put_pixel(x, y, c);
            }
        }
    }
    img
}

/// A little-endian TIFF with the EXIF of a photo: camera, capture time and
/// (unless `gps` is None) a position.
fn exif_tiff(make: &str, model: &str, taken: &str, gps: Option<(f64, f64)>) -> Vec<u8> {
    // (tag, type, count, value bytes); values longer than 4 bytes go after
    // the IFD and are pointed to.
    type Entry = (u16, u16, u32, Vec<u8>);
    fn ascii(s: &str) -> (u16, u32, Vec<u8>) {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        (2, v.len() as u32, v)
    }
    fn rationals(vals: &[(u32, u32)]) -> (u16, u32, Vec<u8>) {
        let mut v = Vec::new();
        for (n, d) in vals {
            v.extend(n.to_le_bytes());
            v.extend(d.to_le_bytes());
        }
        (5, vals.len() as u32, v)
    }
    fn dms(x: f64) -> Vec<(u32, u32)> {
        let x = x.abs();
        let d = x.floor();
        let m = ((x - d) * 60.0).floor();
        let s = ((x - d) * 60.0 - m) * 60.0;
        vec![
            (d as u32, 1),
            (m as u32, 1),
            ((s * 100.0).round() as u32, 100),
        ]
    }
    fn ifd(out: &mut Vec<u8>, entries: &[Entry]) {
        let start = out.len();
        let data_at = start + 2 + entries.len() * 12 + 4;
        let mut data = Vec::new();
        out.extend((entries.len() as u16).to_le_bytes());
        for (tag, ty, count, value) in entries {
            out.extend(tag.to_le_bytes());
            out.extend(ty.to_le_bytes());
            out.extend(count.to_le_bytes());
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                out.extend(v);
            } else {
                out.extend(((data_at + data.len()) as u32).to_le_bytes());
                data.extend(value);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            }
        }
        out.extend(0u32.to_le_bytes());
        out.extend(data);
    }
    let e = |tag: u16, (ty, count, v): (u16, u32, Vec<u8>)| (tag, ty, count, v);
    let long = |v: u32| (4u16, 1u32, v.to_le_bytes().to_vec());

    let mut out = b"II*\0".to_vec();
    out.extend(8u32.to_le_bytes());
    // IFD0's size is known up front, so the sub-IFDs' offsets are too.
    let ifd0_len = |entries: &[Entry]| {
        2 + entries.len() * 12
            + 4
            + entries
                .iter()
                .filter(|e| e.3.len() > 4)
                .map(|e| e.3.len().div_ceil(2) * 2)
                .sum::<usize>()
    };
    let mut ifd0 = vec![
        e(0x010F, ascii(make)),
        e(0x0110, ascii(model)),
        e(0x8769, long(0)),
    ];
    if gps.is_some() {
        ifd0.push(e(0x8825, long(0)));
    }
    let exif_at = 8 + ifd0_len(&ifd0);
    let exif_entries = vec![e(0x9003, ascii(taken))];
    let gps_at = exif_at + ifd0_len(&exif_entries);
    ifd0[2] = e(0x8769, long(exif_at as u32));
    if gps.is_some() {
        ifd0[3] = e(0x8825, long(gps_at as u32));
    }
    ifd(&mut out, &ifd0);
    ifd(&mut out, &exif_entries);
    if let Some((lat, lon)) = gps {
        let r = |s: &str| e(0, ascii(s));
        let (lat_ref, lon_ref) = (
            if lat < 0.0 { "S" } else { "N" },
            if lon < 0.0 { "W" } else { "E" },
        );
        let mut entries = vec![
            (0x0000, 1, 4, vec![2, 3, 0, 0]),
            r(lat_ref),
            e(0x0002, rationals(&dms(lat))),
            r(lon_ref),
            e(0x0004, rationals(&dms(lon))),
        ];
        entries[1].0 = 0x0001;
        entries[3].0 = 0x0003;
        ifd(&mut out, &entries);
    }
    out
}

/// JPEG bytes of `img` with `tiff` as its EXIF (APP1) segment.
fn jpeg(img: &RgbImage, quality: u8, tiff: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    JpegEncoder::new_with_quality(&mut plain, quality)
        .encode_image(img)
        .expect("encoding a JPEG in memory");
    let mut out = plain[..2].to_vec(); // SOI
    out.extend([0xFF, 0xE1]);
    out.extend(((tiff.len() + 8) as u16).to_be_bytes());
    out.extend(b"Exif\0\0");
    out.extend(tiff);
    out.extend(&plain[2..]);
    out
}

/// The EXIF of photo `i`.
fn photo_exif(seed: u64, i: u64) -> Vec<u8> {
    let mut r = Rng::new(seed ^ 0x5EED, i);
    let (make, model) = CAMERAS[r.below(CAMERAS.len() as u64) as usize];
    let taken = format!(
        "{:04}:{:02}:{:02} {:02}:{:02}:{:02}",
        2000 + r.below(25),
        1 + r.below(12),
        1 + r.below(28),
        r.below(24),
        r.below(60),
        r.below(60)
    );
    // Two in three have a position, within some 20 km of a city.
    let gps = (r.below(3) > 0).then(|| {
        let (lat, lon) = PLACES[r.below(PLACES.len() as u64) as usize];
        (lat + (r.unit() - 0.5) * 0.3, lon + (r.unit() - 0.5) * 0.3)
    });
    exif_tiff(make, model, &taken, gps)
}

fn words(r: &mut Rng, n: usize) -> String {
    let mut s = String::new();
    for k in 0..n {
        if k > 0 {
            s.push(if k % 12 == 0 { '\n' } else { ' ' });
        }
        // About one file in ten has a rare word.
        let w = if r.below(n as u64 * 10) == 0 {
            RARE[r.below(RARE.len() as u64) as usize]
        } else {
            WORDS[r.below(WORDS.len() as u64) as usize]
        };
        s.push_str(w);
    }
    s
}

/// A one-page PDF with `text` as its text layer.
fn pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_string(),
        format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (k, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", k + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

/// The bytes of file `i`.
fn content(seed: u64, i: u64) -> Vec<u8> {
    match plan(seed, i) {
        Item::Photo => jpeg(&scene(seed, i, 96, 72), 85, &photo_exif(seed, i)),
        Item::Variant(of) => {
            // Smaller and re-encoded: other bytes, a similar picture.
            let small = image::imageops::resize(
                &scene(seed, of, 96, 72),
                80,
                60,
                image::imageops::FilterType::Triangle,
            );
            jpeg(&small, 70, &photo_exif(seed, of))
        }
        Item::Copy(of) => content(seed, of),
        Item::Text => {
            let mut r = Rng::new(seed ^ 0x7E47, i);
            let n = 20 + r.below(300) as usize;
            format!("note {i}\n{}\n", words(&mut r, n)).into_bytes()
        }
        Item::Pdf => {
            let mut r = Rng::new(seed ^ 0x9DF, i);
            let n = 30 + r.below(40) as usize;
            pdf(&words(&mut r, n).replace('\n', " "))
        }
    }
}

/// Where file `i` goes: folders of at most 500 files.
fn path_of(dir: &Path, seed: u64, i: u64) -> PathBuf {
    let folder = i / 500;
    let (top, ext) = match plan(seed, i) {
        Item::Photo | Item::Variant(_) => ("photos", "jpg"),
        // A copy of a copy: the extension of the original.
        Item::Copy(mut of) => loop {
            match plan(seed, of) {
                Item::Copy(next) => of = next,
                Item::Text => break ("copies", "txt"),
                Item::Pdf => break ("copies", "pdf"),
                Item::Photo | Item::Variant(_) => break ("copies", "jpg"),
            }
        },
        Item::Text => ("notes", "txt"),
        Item::Pdf => ("papers", "pdf"),
    };
    dir.join(top)
        .join(format!("{folder:04}"))
        .join(format!("file-{i:07}.{ext}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(dir), Some(n), Some(seed)) = (
        args.first(),
        args.get(1).and_then(|n| n.parse::<u64>().ok()),
        args.get(2).map_or(Some(1), |s| s.parse::<u64>().ok()),
    ) else {
        eprintln!("usage: synth_corpus DIR N [SEED]");
        std::process::exit(2);
    };
    let dir = Path::new(dir);
    let bytes: u64 = (0..n)
        .into_par_iter()
        .map(|i| {
            let path = path_of(dir, seed, i);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let data = content(seed, i);
            let mut f = fs::File::create(&path).unwrap();
            f.write_all(&data).unwrap();
            data.len() as u64
        })
        .sum();
    println!(
        "wrote {n} files, {:.1} MB, to {}",
        bytes as f64 / 1e6,
        dir.display()
    );
}
