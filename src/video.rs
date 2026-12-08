//! Capture metadata of videos (creation time, GPS, camera), read by `ffprobe`
//! from the container's tags.
//!
//! Phones write these as MP4/QuickTime tags: Apple as
//! `com.apple.quicktime.*` (a local creation time with its offset), Android as
//! `location` and `com.android.*`; nearly every container has a UTC
//! `creation_time`.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;

use serde_json::{Map, Value};

use crate::extract::{Media, exif_date_valid};
use crate::tools::{self, FFPROBE};

/// ffprobe's JSON for tags only is small; a file with absurdly many or large
/// tags is cut off here and then not parsed.
const OUTPUT_LIMIT: u64 = 1024 * 1024;

/// Read a video's metadata with ffprobe. None if ffprobe is missing (counted
/// for the report) or fails, or the file has none of these tags.
pub fn read(path: &Path) -> Option<Media> {
    let Some(exe) = FFPROBE.path() else {
        FFPROBE.skipped.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let mut cmd = Command::new(exe);
    cmd.args([
        "-v",
        "quiet",
        // No network. Local files a crafted file refers to can still be
        // opened (an HLS-like playlist, say; QuickTime's external references
        // are off by default), but only tags are read from the output, so
        // the worst is wrong metadata for this file.
        "-protocol_whitelist",
        "file",
        "-print_format",
        "json",
        "-show_entries",
        "format_tags:stream_tags",
    ])
    .arg(tools::ffmpeg_input(path));
    let out = tools::capture(cmd, "ffprobe", path, OUTPUT_LIMIT, tools::TIMEOUT)?;
    if !out.success || out.truncated {
        return None;
    }
    let json: Value = serde_json::from_str(&out.stdout).ok()?;
    let media = from_probe(&json);
    (media != Media::default()).then_some(media)
}

/// Media from ffprobe's `{"format": {"tags": …}, "streams": [{"tags": …}]}`.
fn from_probe(json: &Value) -> Media {
    let format = json.pointer("/format/tags").and_then(Value::as_object);
    let streams: Vec<&Map<String, Value>> = json
        .get("streams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("tags").and_then(Value::as_object))
        .collect();
    // Container tags first, then the streams', in order.
    let all: Vec<&Map<String, Value>> = format.into_iter().chain(streams).collect();
    // Every value of these tags, in this order, so that a placeholder in one
    // place does not hide a real value in another.
    let values = |names: &[&str]| -> Vec<&str> {
        names
            .iter()
            .flat_map(|name| {
                all.iter().filter_map(move |tags| {
                    tags.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name))
                        .and_then(|(_, v)| v.as_str())
                })
            })
            .map(|s| s.trim_matches(|c: char| c == '\0' || c.is_whitespace()))
            .filter(|s| !s.is_empty())
            .collect()
    };

    // Apple's local time with offset is better than the UTC creation_time,
    // which also changes when a video is re-encoded or edited.
    // ffprobe joins the values of a repeated tag with `;`: each is a candidate.
    let candidates = |names: &[&str]| -> Vec<String> {
        values(names)
            .iter()
            .flat_map(|v| v.split(';'))
            .map(|v| v.trim().to_string())
            .collect()
    };
    let taken_at = candidates(&["com.apple.quicktime.creationdate", "creation_time"])
        .iter()
        .find_map(|s| iso_date(s));
    let (lat, lon) = candidates(&[
        "com.apple.quicktime.location.ISO6709",
        "location",
        "location-eng",
    ])
    .iter()
    .find_map(|s| iso6709(s))
    .map_or((None, None), |(lat, lon)| (Some(lat), Some(lon)));
    let text = |names: &[&str]| values(names).first().map(|s| s.to_string());

    Media {
        taken_source: taken_at.is_some().then_some("metadata"),
        taken_at,
        lat,
        lon,
        make: text(&[
            "com.apple.quicktime.make",
            "make",
            "com.android.manufacturer",
        ]),
        model: text(&["com.apple.quicktime.model", "model", "com.android.model"]),
    }
}

/// A container date (`2019-06-14T10:30:45.000000Z`,
/// `2019-06-14T12:30:45+0200`, `2019-06-14 12:30:45`) as castle's
/// `2019-06-14T12:30:45[+02:00|Z]`. None for malformed dates and the zero
/// dates of QuickTime (1904) and Unix (1970).
pub(crate) fn iso_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let b = raw.as_bytes();
    if b.len() < 19 || !matches!(b[10], b'T' | b' ') {
        return None;
    }
    let num = |i: usize, j: usize| -> Option<u32> {
        let s = raw.get(i..j)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    if [4, 7].iter().any(|&i| b[i] != b'-') || [13, 16].iter().any(|&i| b[i] != b':') {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !exif_date_valid(y, mo, d, h, mi, s) {
        return None;
    }
    let date = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
    if date == "1904-01-01T00:00:00" || date == "1970-01-01T00:00:00" {
        return None;
    }

    // Fractional seconds, then the zone.
    let mut rest = &raw[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &frac[digits..];
    }
    let zone = match rest {
        "" => String::new(),
        "Z" | "z" => "Z".to_string(),
        _ => offset(rest)?,
    };
    Some(date + &zone)
}

/// `+0200`, `+02:00` or `+02` as `+02:00`, within ±14:00.
fn offset(s: &str) -> Option<String> {
    let (sign, hm) = s.split_at_checked(1)?;
    if !matches!(sign, "+" | "-") {
        return None;
    }
    let hm = hm.replacen(':', "", 1);
    if !hm.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m) = match hm.len() {
        2 => (hm.parse::<u32>().ok()?, 0),
        4 => (hm[..2].parse::<u32>().ok()?, hm[2..].parse::<u32>().ok()?),
        _ => return None,
    };
    (m < 60 && h * 60 + m <= 14 * 60).then(|| format!("{sign}{h:02}:{m:02}"))
}

/// Latitude and longitude from an ISO 6709 string such as
/// `+38.7223-009.1393+012.345/` (altitude ignored). Degrees may also be
/// written as `±DDMM.mm` / `±DDDMM.mm` or with seconds, `±DDMMSS.s`.
fn iso6709(s: &str) -> Option<(f64, f64)> {
    let s = s.trim().trim_end_matches('/');
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in s.char_indices().skip(1) {
        if matches!(c, '+' | '-') {
            parts.push(&s[start..i]);
            start = i;
        }
    }
    parts.push(&s[start..]);
    let [lat, lon, ..] = parts[..] else {
        return None;
    };
    let lat = angle(lat, 2, 90.0)?;
    let lon = angle(lon, 3, 180.0)?;
    // 0,0 is the placeholder of devices without a fix, not a real place.
    (lat != 0.0 || lon != 0.0).then_some((lat, lon))
}

/// A signed ISO 6709 angle whose degrees take `deg_digits` digits.
fn angle(s: &str, deg_digits: usize, max: f64) -> Option<f64> {
    let (sign, body) = s.split_at_checked(1)?;
    let sign = match sign {
        "+" => 1.0,
        "-" => -1.0,
        _ => return None,
    };
    let int_len = body.find('.').unwrap_or(body.len());
    if int_len == 0
        || !body
            .bytes()
            .enumerate()
            .all(|(i, c)| c.is_ascii_digit() || (c == b'.' && i == int_len))
    {
        return None;
    }
    let value: f64 = body.parse().ok()?;
    let (int, d) = (&body[..int_len], deg_digits);
    let v = if int.len() == d {
        value
    } else if int.len() == d + 2 {
        let (deg, min) = (
            int[..d].parse::<f64>().ok()?,
            value - int[..d].parse::<f64>().ok()? * 100.0,
        );
        (min < 60.0).then_some(deg + min / 60.0)?
    } else if int.len() == d + 4 {
        let deg = int[..d].parse::<f64>().ok()?;
        let min = int[d..d + 2].parse::<f64>().ok()?;
        let sec = value - deg * 10_000.0 - min * 100.0;
        (min < 60.0 && sec < 60.0).then_some(deg + min / 60.0 + sec / 3600.0)?
    } else {
        return None;
    };
    (v.is_finite() && v <= max).then_some(sign * v)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn container_dates() {
        let cases = [
            ("2019-06-14T10:30:45.000000Z", Some("2019-06-14T10:30:45Z")),
            (
                "2019-06-14T12:30:45+0200",
                Some("2019-06-14T12:30:45+02:00"),
            ),
            (
                "2019-06-14T12:30:45-07:00",
                Some("2019-06-14T12:30:45-07:00"),
            ),
            ("2019-06-14 12:30:45", Some("2019-06-14T12:30:45")),
            ("2019-06-14T10:30:45Z;2019-06-14T10:30:45Z", None),
            ("1904-01-01T00:00:00.000000Z", None),
            ("1970-01-01T00:00:00Z", None),
            ("2019-02-30T00:00:00Z", None),
            ("2019-06-14T25:00:00Z", None),
            ("2019-06-14T12:30:45+2500", None),
            ("2019-06-14T12:30:45.Z", None),
            ("2019-06-14T12:30:45 junk", None),
            ("2019-06-14", None),
            ("", None),
            ("2019-06-14T12:30:4５Z", None),
        ];
        for (raw, want) in cases {
            assert_eq!(iso_date(raw).as_deref(), want, "{raw:?}");
        }
    }

    #[test]
    fn iso6709_positions() {
        let near = |got: Option<(f64, f64)>, lat: f64, lon: f64| {
            let (a, b) = got.unwrap();
            assert!((a - lat).abs() < 1e-6 && (b - lon).abs() < 1e-6, "{a},{b}");
        };
        near(iso6709("+38.7223-009.1393+012.345/"), 38.7223, -9.1393);
        near(iso6709("+38.7223-009.1393/"), 38.7223, -9.1393);
        near(iso6709("-33.8688+151.2093"), -33.8688, 151.2093);
        // Degrees and minutes; degrees, minutes and seconds.
        near(iso6709("+3843.338-00908.358/"), 38.7223, -9.1393);
        near(
            iso6709("+384320.28-0090820.28/"),
            38.0 + 43.0 / 60.0 + 20.28 / 3600.0,
            -(9.0 + 8.0 / 60.0 + 20.28 / 3600.0),
        );
        assert_eq!(iso6709("+00.0000+000.0000/"), None, "0,0 is no fix");
        assert_eq!(iso6709("+91.0000+000.0000/"), None);
        assert_eq!(iso6709("+38.7223/"), None);
        assert_eq!(iso6709("38.7223,-9.1393"), None);
        assert_eq!(iso6709("+3861.000-00908.358/"), None, "61 minutes");
        assert_eq!(iso6709(""), None);
    }

    #[test]
    fn apple_tags_win_over_generic_ones() {
        let json = json!({
            "streams": [{"tags": {"creation_time": "2019-06-14T10:30:45.000000Z"}}],
            "format": {"tags": {
                "creation_time": "2019-06-14T10:30:45.000000Z",
                "com.apple.quicktime.creationdate": "2019-06-14T12:30:45+0200",
                "com.apple.quicktime.location.ISO6709": "+38.7223-009.1393+012.000/",
                "com.apple.quicktime.make": "Apple",
                "com.apple.quicktime.model": "iPhone X",
            }}
        });
        let m = from_probe(&json);
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14T12:30:45+02:00"));
        assert_eq!(m.taken_source, Some("metadata"));
        assert_eq!(
            (m.make.as_deref(), m.model.as_deref()),
            (Some("Apple"), Some("iPhone X"))
        );
        assert!(m.lat.is_some() && m.lon.is_some());
    }

    #[test]
    fn android_tags_and_stream_fallback() {
        let json = json!({
            "streams": [{"tags": {"creation_time": "2015-06-14T10:30:45.000000Z"}}],
            "format": {"tags": {
                "creation_time": "1970-01-01T00:00:00.000000Z",
                "location": "+38.7223-009.1393/",
                "com.android.manufacturer": "Google",
                "com.android.model": "Pixel 3",
            }}
        });
        let m = from_probe(&json);
        // The container's zero date is skipped for the stream's real one.
        assert_eq!(m.taken_at.as_deref(), Some("2015-06-14T10:30:45Z"));
        assert_eq!(m.make.as_deref(), Some("Google"));
        assert_eq!(m.model.as_deref(), Some("Pixel 3"));
        assert!((m.lat.unwrap() - 38.7223).abs() < 1e-9);
    }

    #[test]
    fn every_value_of_a_repeated_tag_is_tried() {
        // ffprobe's output for a MOV with two of each Apple tag: a placeholder
        // date first, and the same position twice.
        let json = json!({"format": {"tags": {
            "creation_time": "2019-06-14T10:30:45.000000Z",
            "com.apple.quicktime.creationdate": "1970-01-01T00:00:00Z;2019-06-14T12:30:45+0200",
            "com.apple.quicktime.location.ISO6709": "+38.7223-009.1393/;+38.7223-009.1393/",
        }}});
        let m = from_probe(&json);
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14T12:30:45+02:00"));
        assert!((m.lat.unwrap() - 38.7223).abs() < 1e-9);
        assert!((m.lon.unwrap() + 9.1393).abs() < 1e-9);
        // A bad first position falls back to the next.
        let json =
            json!({"format": {"tags": {"location": "+00.0000+000.0000/;+38.7223-009.1393/"}}});
        assert!(from_probe(&json).lat.is_some());
    }

    #[test]
    fn no_tags_no_media() {
        assert_eq!(from_probe(&json!({})), Media::default());
        assert_eq!(
            from_probe(&json!({"format": {"tags": {"encoder": "Lavf"}}})),
            Media::default()
        );
    }

    /// Whether ffprobe and ffmpeg are installed. CI installs them on Linux,
    /// so there they must be present.
    pub fn have_ffmpeg() -> bool {
        let found = FFPROBE.path().is_some() && tools::find_in_path("ffmpeg").is_some();
        if !found && std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
            panic!("ffmpeg must be installed in CI");
        }
        if !found {
            say!("ffmpeg/ffprobe not installed; skipping");
        }
        found
    }

    /// A tiny MP4 with the given `-metadata` pairs, made by ffmpeg (check
    /// `have_ffmpeg` first).
    pub fn video_with(dir: &Path, name: &str, tags: &[(&str, &str)]) -> std::path::PathBuf {
        let ffmpeg = tools::find_in_path("ffmpeg").expect("ffmpeg");
        std::fs::create_dir_all(dir).unwrap();
        let out = dir.join(name);
        let mut cmd = Command::new(ffmpeg);
        // MPEG-4 Part 2 is built into ffmpeg and fits MP4, MOV and 3GP.
        cmd.args(["-v", "error", "-y", "-f", "lavfi"]).args([
            "-i",
            "color=c=black:s=176x144:d=0.1",
            "-c:v",
            "mpeg4",
        ]);
        for (k, v) in tags {
            cmd.arg("-metadata").arg(format!("{k}={v}"));
        }
        cmd.args(["-movflags", "use_metadata_tags"]).arg(&out);
        assert!(cmd.status().unwrap().success(), "ffmpeg failed");
        out
    }

    #[test]
    fn reads_a_real_video_when_ffmpeg_is_installed() {
        if !have_ffmpeg() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-video-{}", std::process::id()));
        let video = video_with(
            &dir,
            "v.mov",
            &[
                ("creation_time", "2019-06-14T10:30:45Z"),
                (
                    "com.apple.quicktime.creationdate",
                    "2019-06-14T12:30:45+0200",
                ),
                (
                    "com.apple.quicktime.location.ISO6709",
                    "+38.7223-009.1393+012.000/",
                ),
                ("com.apple.quicktime.make", "Apple"),
                ("com.apple.quicktime.model", "iPhone X"),
            ],
        );
        let m = read(&video).unwrap();
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14T12:30:45+02:00"));
        assert_eq!(m.model.as_deref(), Some("iPhone X"));
        assert!((m.lon.unwrap() + 9.1393).abs() < 1e-9);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
