//! Perceptual hashes of photos, to find near-duplicates: copies that were
//! resized, re-encoded or slightly edited, which `castle dups` (same bytes)
//! misses.
//!
//! The hash is a 64-bit pHash of the photo's preview (`thumb::photo_preview`:
//! upright, at most 320 pixels on a side), so it covers the types previews
//! cover.
//! The preview is shrunk to 32 × 32 gray pixels; the hash has one bit per
//! low-frequency coefficient of their discrete cosine transform (the 8 × 8
//! lowest), set where it is above their median. The transform uses integer
//! arithmetic, so the hash is the same on every machine for the same pixels.
//!
//! Similar photos have hashes a short Hamming distance apart. `groups` finds
//! every pair within a threshold `t` without comparing all pairs
//! (multi-index hashing): split into `m` chunks of bits, two hashes within
//! `t` of each other have a chunk within `t / m` bits of each other
//! (pigeonhole), so each hash is only compared with those whose chunk is
//! that close to its own, looked up by value.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::Ordering;

use image::DynamicImage;
use image::imageops::FilterType;

use crate::thumb;
use crate::tools::{FFMPEG, FFPROBE};

/// Side of the gray image the transform works on.
const N: usize = 32;
/// Side of the block of low frequencies the hash keeps.
const K: usize = 8;
/// Fixed-point scale of the cosine table.
const SCALE: f64 = 4096.0;

/// Default `--threshold`: re-encoded and resized copies are usually within
/// 4, lightly edited ones (cropped a little, brightened) within 10.
pub const DEFAULT_THRESHOLD: u32 = 8;
/// Largest threshold: beyond it, unrelated photos match, and grouping takes
/// nearly as long as comparing every pair.
pub const MAX_THRESHOLD: u32 = 16;

/// The perceptual hash of the photo at `path`, of type `mime`; None for
/// types without a preview and photos that cannot be decoded.
pub fn of_file(path: &Path, mime: &str) -> Option<u64> {
    let preview = thumb::photo_preview(path, mime)?;
    // ffmpeg needs ffprobe (from the same package) to find tiled photos.
    if preview.is_err()
        && thumb::needs_ffmpeg(mime)
        && (FFMPEG.path().is_none() || FFPROBE.path().is_none())
    {
        FFMPEG.skipped.fetch_add(1, Ordering::Relaxed);
    }
    preview.ok().map(|img| of(&img))
}

/// `COS[u][x]` = cos((2x + 1)uπ / 2N), in fixed point. Rounded to integers,
/// so a last-bit difference in `cos` between platforms cannot change it.
static COS: LazyLock<[[i64; N]; K]> = LazyLock::new(|| {
    let mut t = [[0; N]; K];
    for (u, row) in t.iter_mut().enumerate() {
        for (x, c) in row.iter_mut().enumerate() {
            let angle = ((2 * x + 1) * u) as f64 * std::f64::consts::PI / (2 * N) as f64;
            *c = (angle.cos() * SCALE).round() as i64;
        }
    }
    t
});

/// The perceptual hash of a picture.
pub fn of(img: &DynamicImage) -> u64 {
    let gray = image::imageops::resize(&img.to_luma8(), N as u32, N as u32, FilterType::Triangle);
    let px = |x: usize, y: usize| i64::from(gray.get_pixel(x as u32, y as u32)[0]);
    let cos = &*COS;
    // Rows first: rows[y][u], then columns: coeffs[v * K + u].
    let mut rows = [[0i64; K]; N];
    for (y, row) in rows.iter_mut().enumerate() {
        for (u, out) in row.iter_mut().enumerate() {
            *out = (0..N).map(|x| px(x, y) * cos[u][x]).sum();
        }
    }
    let mut coeffs = [0i64; K * K];
    for v in 0..K {
        for u in 0..K {
            coeffs[v * K + u] = (0..N).map(|y| rows[y][u] * cos[v][y]).sum();
        }
    }
    // The median of the coefficients but the first (the mean brightness,
    // larger than all others): the hash says how the picture varies, not
    // how bright it is.
    let mut sorted = coeffs[1..].to_vec();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    coeffs
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c > median)
        .fold(0, |h, (i, _)| h | 1 << i)
}

/// The number of bits in which two hashes differ.
pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Groups of the indexes of `hashes` linked by distances of at most
/// `threshold` (transitively: in a chain of photos each like the next, the
/// ends can be further apart). Groups of two or more only, each sorted, in
/// the order of their first index.
pub fn groups(hashes: &[u64], threshold: u32) -> Vec<Vec<usize>> {
    // Equal hashes are compared once.
    let mut by_value: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, &h) in hashes.iter().enumerate() {
        by_value.entry(h).or_default().push(i);
    }
    let mut values: Vec<u64> = by_value.keys().copied().collect();
    values.sort_unstable();

    let mut sets = UnionFind::new(values.len());
    // Equal hashes are grouped already, and distinct ones are further apart.
    if threshold > 0 {
        link(&values, threshold, plan(values.len(), threshold), &mut sets);
    }

    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, v) in values.iter().enumerate() {
        members
            .entry(sets.find(i))
            .or_default()
            .extend(&by_value[v]);
    }
    let mut out: Vec<Vec<usize>> = members
        .into_values()
        .filter(|g| g.len() > 1)
        .map(|mut g| {
            g.sort_unstable();
            g
        })
        .collect();
    out.sort_unstable_by_key(|g| g[0]);
    out
}

/// Link the `values` within `threshold` of each other in `sets`: with
/// `Some((chunks, radius))` (from `plan`) by multi-index hashing, with None
/// by comparing every pair.
fn link(values: &[u64], threshold: u32, plan: Option<(usize, u32)>, sets: &mut UnionFind) {
    let mut link = |i: usize, j: usize| {
        if distance(values[i], values[j]) <= threshold {
            sets.union(i, j);
        }
    };
    let Some((chunks, radius)) = plan else {
        for i in 0..values.len() {
            for j in i + 1..values.len() {
                link(i, j);
            }
        }
        return;
    };
    for c in 0..chunks {
        let (lo, hi) = (c * 64 / chunks, (c + 1) * 64 / chunks);
        let key = |v: u64| ((v >> lo) & ((1 << (hi - lo)) - 1)) as usize;
        // The values by chunk (a counting sort): first `end[k + 1]` counts
        // the values whose chunk is `k`, then is where they start in
        // `order`; after filling `order`, `end[k]` is where they end.
        let mut end = vec![0u32; (1 << (hi - lo)) + 1];
        for &v in values {
            end[key(v) + 1] += 1;
        }
        for k in 1..end.len() {
            end[k] += end[k - 1];
        }
        let mut order = vec![0u32; values.len()];
        for (i, &v) in values.iter().enumerate() {
            let k = key(v);
            order[end[k] as usize] = i as u32;
            end[k] += 1;
        }
        let bucket = |k: usize| {
            let start = if k == 0 { 0 } else { end[k - 1] };
            &order[start as usize..end[k] as usize]
        };
        let flips = flips(hi - lo, radius);
        for (i, &v) in values.iter().enumerate() {
            for &flip in &flips {
                for &j in bucket(key(v) ^ flip) {
                    if j as usize > i {
                        link(i, j as usize);
                    }
                }
            }
        }
    }
}

/// How `groups` finds the pairs within `threshold` among `n` hashes:
/// split into `chunks`, some chunk of the two hashes is within
/// `radius = threshold / chunks` bits, so each hash is compared with those
/// whose chunk is within `radius` of its own. The split with the least
/// expected work (for evenly spread hashes), counting the table of each
/// chunk's values, or None when comparing every pair is less. At least 3
/// chunks, so that a table (2^22 entries at most, 16 MiB) is not too large.
fn plan(n: usize, threshold: u32) -> Option<(usize, u32)> {
    // A lookup costs about as much as a few comparisons, a table entry two.
    const LOOKUP: f64 = 4.0;
    const ENTRY: f64 = 2.0;
    let n = n as f64;
    let naive = n * (n - 1.0) / 2.0;
    (3..=(threshold as usize + 1).clamp(3, 64))
        .map(|chunks| {
            let radius = threshold / chunks as u32;
            let width = 64 / chunks as u32;
            let widest = 64u32.div_ceil(chunks as u32);
            let keys = (0..=radius.min(width))
                .map(|k| choose(width, k))
                .sum::<f64>();
            let per_bucket = n / 2f64.powi(width as i32);
            let lookups = n * chunks as f64 * keys * (LOOKUP + per_bucket);
            let tables = chunks as f64 * 2f64.powi(widest as i32) * ENTRY;
            (lookups + tables, chunks, radius)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|&(cost, ..)| cost < naive)
        .map(|(_, chunks, radius)| (chunks, radius))
}

fn choose(n: u32, k: u32) -> f64 {
    (0..k)
        .map(|i| f64::from(n - i) / f64::from(i + 1))
        .product()
}

/// Every mask of at most `radius` of `width` bits, the empty one included.
fn flips(width: usize, radius: u32) -> Vec<usize> {
    let mut out = vec![0];
    let mut last = vec![(0usize, 0usize)];
    for _ in 0..radius {
        let mut next = Vec::new();
        for &(mask, from) in &last {
            for b in from..width {
                next.push((mask | 1 << b, b + 1));
            }
        }
        out.extend(next.iter().map(|&(m, _)| m));
        last = next;
    }
    out
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b)] = a.min(b);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// A made-up picture: soft gradients and a few shapes, depending on `seed`.
    pub fn scene(w: u32, h: u32, seed: u32) -> RgbImage {
        let s = seed as f64;
        RgbImage::from_fn(w, h, |x, y| {
            let (fx, fy) = (x as f64 / w as f64, y as f64 / h as f64);
            let wave = ((fx * (3.0 + s) + s).sin() * (fy * (2.0 + s * 0.7)).cos() + 1.0) / 2.0;
            let disc = ((fx - 0.3 - 0.05 * s).powi(2) + (fy - 0.6).powi(2)) < 0.04;
            let bar = (fy - 0.25).abs() < 0.06 && fx > 0.4;
            let v = if disc {
                0.95
            } else if bar {
                0.1
            } else {
                wave
            };
            let v = (v * 255.0) as u8;
            Rgb([v, v.saturating_sub(30), 255 - v / 2])
        })
    }

    fn hash(img: RgbImage) -> u64 {
        of(&DynamicImage::from(img))
    }

    fn reencoded(img: &RgbImage, quality: u8) -> RgbImage {
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality)
            .encode_image(img)
            .unwrap();
        image::load_from_memory(&buf).unwrap().to_rgb8()
    }

    #[test]
    fn copies_are_close_and_other_pictures_far() {
        let original = scene(640, 480, 1);
        let h = hash(original.clone());
        let resized = image::imageops::resize(&original, 200, 150, FilterType::Lanczos3);
        let brighter = RgbImage::from_fn(640, 480, |x, y| {
            let p = original.get_pixel(x, y);
            Rgb(p.0.map(|c| c.saturating_add(12)))
        });
        let mut marked = original.clone();
        for x in 600..630 {
            for y in 440..470 {
                marked.put_pixel(x, y, Rgb([255, 255, 255]));
            }
        }
        for (name, copy) in [
            ("resized", resized),
            ("re-encoded", reencoded(&original, 40)),
            ("brighter", brighter),
            ("marked", marked),
        ] {
            let d = distance(h, hash(copy));
            assert!(d <= 4, "{name}: {d}");
        }
        for seed in 2..6 {
            let d = distance(h, hash(scene(640, 480, seed)));
            assert!(d > 16, "seed {seed}: {d}");
        }
    }

    #[test]
    fn hashes_are_stable() {
        // A change to the hash must bump SCHEMA_VERSION, so indexes get the
        // new one.
        assert_eq!(hash(scene(64, 48, 3)), 0x46cc_2579_996c_ec93);
        assert_eq!(COS[0][0], 4096);
        assert_eq!(COS[1][0], 4091);
    }

    #[test]
    fn groups_link_close_hashes() {
        let a = 0x0123_4567_89ab_cdef_u64;
        let hashes = [
            a,
            !a,
            a ^ 0b111,             // 3 from a
            a ^ 0b111 ^ 0xf << 40, // 4 from the last, 7 from a
            !a ^ 1 << 63,          // 1 from !a
            a,                     // equal
            0x5555_5555_5555_5555,
        ];
        assert_eq!(groups(&hashes, 4), [vec![0, 2, 3, 5], vec![1, 4]]);
        assert_eq!(groups(&hashes, 3), [vec![0, 2, 5], vec![1, 4]]);
        assert_eq!(groups(&hashes, 0), [vec![0, 5]]);
        assert!(groups(&[], 8).is_empty());
    }

    #[test]
    #[ignore = "timing; run with --release --ignored --nocapture"]
    fn groups_of_many_hashes_are_fast() {
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        let hashes: Vec<u64> = (0..200_000)
            .map(|i| {
                // Every tenth a near copy of the one before.
                if i % 10 != 9 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x
                } else {
                    x ^ 0b1011
                }
            })
            .collect();
        let start = std::time::Instant::now();
        let g = groups(&hashes, DEFAULT_THRESHOLD);
        say!("{} groups of 200k hashes in {:?}", g.len(), start.elapsed());
        assert!(g.len() >= 20_000);
    }

    #[test]
    fn every_plan_links_the_same_pairs() {
        let mut x = 0x0bad_5eed_1234_5678_u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let centers: Vec<u64> = (0..15).map(|_| next()).collect();
        let mut values: Vec<u64> = (0..300)
            .map(|i| {
                let mut h = centers[i % centers.len()];
                for _ in 0..(next() % 10) {
                    h ^= 1 << (next() % 64);
                }
                h
            })
            .collect();
        values.sort_unstable();
        values.dedup();
        let parts = |plan: Option<(usize, u32)>, t: u32| {
            let mut sets = UnionFind::new(values.len());
            link(&values, t, plan, &mut sets);
            (0..values.len()).map(|i| sets.find(i)).collect::<Vec<_>>()
        };
        for t in [1, 2, 4, 6, 8, 12, 16] {
            let naive = parts(None, t);
            for chunks in 3..=(t as usize + 1).max(3) {
                let plan = Some((chunks, t / chunks as u32));
                assert_eq!(parts(plan, t), naive, "threshold {t}, {plan:?}");
            }
        }
        // Radii of 1 and 2 are among them, and what plan picks for many.
        assert_eq!(plan(200_000, 8).map(|p| p.1), Some(2));
        assert_eq!(plan(1_000_000, 5).map(|p| p.1), Some(1));
        // Few hashes are compared pairwise, without tables.
        assert_eq!(plan(30, 1), None);
        assert_eq!(plan(40, 3), None);
    }

    #[test]
    fn groups_match_comparing_every_pair() {
        // Pseudo-random hashes in clusters, against the naive way.
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let centers: Vec<u64> = (0..20).map(|_| next()).collect();
        let hashes: Vec<u64> = (0..400)
            .map(|i| {
                let mut h = centers[i % centers.len()];
                for _ in 0..(next() % 8) {
                    h ^= 1 << (next() % 64);
                }
                h
            })
            .collect();
        for t in [0, 1, 2, 3, 5, 8, 12, 16, 24] {
            let mut naive = UnionFind::new(hashes.len());
            for i in 0..hashes.len() {
                for j in i + 1..hashes.len() {
                    if distance(hashes[i], hashes[j]) <= t {
                        naive.union(i, j);
                    }
                }
            }
            let mut expected: HashMap<usize, Vec<usize>> = HashMap::new();
            for i in 0..hashes.len() {
                expected.entry(naive.find(i)).or_default().push(i);
            }
            let mut expected: Vec<Vec<usize>> =
                expected.into_values().filter(|g| g.len() > 1).collect();
            expected.sort_unstable_by_key(|g| g[0]);
            assert_eq!(groups(&hashes, t), expected, "threshold {t}");
        }
    }
}
