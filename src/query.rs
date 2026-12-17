use anyhow::Result;
use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;

use crate::places::{self, Place};
use crate::store::Store;
use crate::{db, phash};

#[derive(Clone, Copy, Debug, Default)]
pub struct LatLon {
    lat: f64,
    lon: f64,
    /// The place these are the coordinates of, if given by name.
    pub place: Option<&'static Place>,
}

impl LatLon {
    pub fn location(&self) -> crate::log::Location {
        crate::log::Location {
            lat: self.lat,
            lon: self.lon,
        }
    }
}

impl std::fmt::Display for LatLon {
    /// `Paris, Île-de-France, France (48.8534, 2.3488)` or `(38.72, -9.14)`
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(p) = self.place {
            write!(f, "{p} ")?;
        }
        write!(f, "({}, {})", self.lat, self.lon)
    }
}

/// A `--path-glob` pattern (globset syntax), compiled. It matches a source
/// path's exact bytes, the whole path, ignoring case; `*` crosses `/`.
///
/// globset folds only ASCII letters (it matches bytes), so letters beyond
/// ASCII are case folded first, in the pattern and paths: `Ü` matches `ü`,
/// and `Σ` both `σ` and a final `ς`.
#[derive(Clone, Debug)]
pub struct PathGlob {
    pattern: String,
    matcher: globset::GlobMatcher,
}

impl PathGlob {
    pub fn new(pattern: &str) -> Result<PathGlob, globset::Error> {
        let build = |p: &str| globset::GlobBuilder::new(p).case_insensitive(true).build();
        let folded = fold_beyond_ascii(pattern);
        if folded != pattern {
            // Errors as given, not folded.
            build(pattern)?;
        }
        let matcher = build(&folded)?.compile_matcher();
        Ok(PathGlob {
            pattern: pattern.to_string(),
            matcher,
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// Whether a path with these bytes matches.
    pub fn is_match(&self, raw: &[u8]) -> bool {
        let is = |b: &[u8]| {
            self.matcher
                .is_match_candidate(&globset::Candidate::from_bytes(b))
        };
        if raw.is_ascii() {
            return is(raw);
        }
        // Valid UTF-8 folded as the pattern is, character by character (not
        // `to_lowercase`, whose final `ς` the pattern's `Σ` would not match);
        // other bytes as they are.
        let mut folded = Vec::with_capacity(raw.len());
        for chunk in raw.utf8_chunks() {
            folded.extend_from_slice(fold(chunk.valid()).as_bytes());
            folded.extend_from_slice(chunk.invalid());
        }
        is(&folded)
    }
}

/// Unicode default case folding, character by character, without context.
fn fold(s: &str) -> String {
    use caseless::Caseless;
    s.chars().default_case_fold().collect()
}

/// A glob with its letters beyond ASCII case folded (see [`fold`]), except
/// in `[...]` classes: globset folds ASCII by itself, and its classes match
/// one byte each, never a letter beyond ASCII, while folding a range could
/// turn it around (`[À-ß]` is `[à-ß]`). A folded letter is never a special
/// character, so this changes only what literals match.
fn fold_beyond_ascii(pattern: &str) -> String {
    if pattern.is_ascii() {
        return pattern.to_string();
    }
    let mut out = String::with_capacity(pattern.len());
    let push_folded = |out: &mut String, c: char| {
        if c.is_ascii() {
            out.push(c);
        } else {
            out.push_str(&fold(c.encode_utf8(&mut [0; 4])));
        }
    };
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                if let Some(escaped) = chars.next() {
                    push_folded(&mut out, escaped);
                }
            }
            '[' => {
                // The class as it is, up to its `]`, which is a member when
                // it comes first (after `!` or `^`), as globset parses it.
                out.push(c);
                if let Some(&n @ ('!' | '^')) = chars.peek() {
                    out.push(n);
                    chars.next();
                }
                let mut first = true;
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == ']' && !first {
                        break;
                    }
                    // A POSIX class, `[:alpha:]`, has its own `]`.
                    if c == '[' {
                        let rest: String = chars.clone().collect();
                        if let Some(name) = rest
                            .strip_prefix(':')
                            .and_then(|r| r.split_once(":]"))
                            .map(|(name, _)| name)
                            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase()))
                        {
                            let len = name.len() + 3;
                            out.extend(chars.by_ref().take(len));
                        }
                    }
                    first = false;
                }
            }
            c => push_folded(&mut out, c),
        }
    }
    out
}

pub fn parse_path_glob(s: &str) -> Result<PathGlob, String> {
    PathGlob::new(s).map_err(|e| e.to_string())
}

/// `LAT,LON` in decimal degrees, or a place name (see `places::lookup`).
pub fn parse_near(s: &str) -> Result<LatLon, String> {
    // A value that starts with a number is coordinates, so a typo in them
    // gets a coordinate error, not a place search. Only finite numbers count:
    // Rust parses `nan` and `inf`, and Nan is a city in Thailand.
    let number = |t: &str| t.trim().parse::<f64>().ok().filter(|x| x.is_finite());
    let first = s.split(',').next().unwrap_or_default();
    if number(first).is_none() {
        let place = places::lookup(s)?;
        return Ok(LatLon {
            lat: place.lat,
            lon: place.lon,
            place: Some(place),
        });
    }
    let (a, b) = s.split_once(',').ok_or("expected LAT,LON")?;
    let lat = number(a).ok_or("invalid latitude")?;
    let lon = number(b).ok_or("invalid longitude")?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("coordinates out of range".into());
    }
    Ok(LatLon {
        lat,
        lon,
        place: None,
    })
}

/// A latitude/longitude box: `SOUTH,WEST,NORTH,EAST` in decimal degrees.
/// West east of east wraps across the antimeridian (`-10,170,10,-170`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

pub fn parse_area(s: &str) -> Result<Area, String> {
    let n: Vec<f64> = s
        .split(',')
        .map(|t| t.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
        .collect::<Option<_>>()
        .ok_or("expected SOUTH,WEST,NORTH,EAST in degrees")?;
    let [south, west, north, east] = n[..] else {
        return Err("expected SOUTH,WEST,NORTH,EAST in degrees".into());
    };
    let lat = -90.0..=90.0;
    let lon = -180.0..=180.0;
    if ![south, north].iter().all(|x| lat.contains(x))
        || ![west, east].iter().all(|x| lon.contains(x))
    {
        return Err("coordinates out of range".into());
    }
    if south > north {
        return Err("south is north of north".into());
    }
    Ok(Area {
        south,
        west,
        north,
        east,
    })
}

pub fn parse_radius(s: &str) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(r) if r.is_finite() && r >= 0.0 => Ok(r),
        _ => Err("expected a distance in km, 0 or more".into()),
    }
}

/// The metadata of blob `b` as search and display use it: what the file says
/// (`media mf`), unless corrected by hand (`corrections c`).
pub(crate) const MEDIA_JOIN: &str =
    "LEFT JOIN media mf ON mf.hash = b.hash LEFT JOIN corrections c ON c.hash = b.hash";
pub(crate) const TAKEN: &str = "coalesce(c.taken_at, mf.taken_at)";
const LAT: &str = "iif(c.lat IS NULL, mf.lat, c.lat)";
const LON: &str = "iif(c.lat IS NULL, mf.lon, c.lon)";

/// ` AND b.hash IN (…)`: blobs whose effective metadata matches: what
/// `media` has matches `media_cond`, unless a correction of `column`
/// overrides it, which must match `corrections_cond`. Takes the values of
/// `media_cond`, then those of `corrections_cond`.
fn candidates(media_cond: &str, corrections_cond: &str, column: &str) -> String {
    format!(
        " AND b.hash IN (
            SELECT hash FROM media WHERE {media_cond}
                AND hash NOT IN (SELECT hash FROM corrections WHERE {column} IS NOT NULL)
            UNION ALL
            SELECT hash FROM corrections WHERE {corrections_cond})"
    )
}

/// What search results are ordered by. Results without the value come last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum SortKey {
    /// Capture time
    #[default]
    Taken,
    /// File name of the first source path, ignoring case and accents
    Name,
    Size,
    /// MIME type
    Type,
    /// Time of the first ingest
    Added,
}

impl SortKey {
    fn sql(self) -> &'static str {
        match self {
            SortKey::Taken => TAKEN,
            SortKey::Name => {
                "(SELECT name_key(min(p.path)) FROM provenance p WHERE p.hash = b.hash)"
            }
            SortKey::Size => "b.size",
            SortKey::Type => "b.mime",
            SortKey::Added => "b.first_seen",
        }
    }
}

/// What a search matches: the filters shared by `find`, `mount` and `export --folder`.
#[derive(clap::Args, Clone, Default)]
pub struct FilterArgs {
    /// Search text, titles, authors or artists, and albums using SQLite FTS5
    /// syntax, e.g. `invoice AND 2021`, `"exact phrase"`, `title:lighthouse`,
    /// `author:quill`, `album:harbour`
    pub text: Option<String>,
    /// Substring of a path the content was ingested from (literal, case-insensitive)
    #[arg(long)]
    pub path: Option<String>,
    /// Glob a path the content was ingested from matches as a whole, ignoring
    /// case: `*.jpg`, `*/2019/*.{pdf,txt}` (`*` crosses `/`)
    #[arg(long, value_name = "PATTERN", value_parser = parse_path_glob)]
    pub path_glob: Option<PathGlob>,
    /// MIME type prefix, e.g. `image/`, `application/pdf`
    #[arg(long)]
    pub mime: Option<String>,
    /// Substring of any track artist or the album artist (literal, case-insensitive)
    #[arg(long, value_name = "NAME")]
    pub artist: Option<String>,
    /// Substring of the album name (literal, case-insensitive)
    #[arg(long, value_name = "NAME")]
    pub album: Option<String>,
    /// Only content without indexed text, e.g. scans: `--mime application/pdf --no-text`
    #[arg(long, conflicts_with = "text")]
    pub no_text: bool,
    /// Kind of content
    #[arg(long, value_parser = ["image", "video", "audio", "document", "text", "archive", "other"])]
    pub kind: Option<String>,
    /// Captured at or after this ISO prefix: 2019, 2019-06, 2019-06-01
    #[arg(long)]
    pub after: Option<String>,
    /// Captured before this ISO prefix (exclusive)
    #[arg(long)]
    pub before: Option<String>,
    /// Has this tag (ignoring case); repeat for content that has all of them
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Captured near a city or town (`Paris`, `Paris, Texas`) or LAT,LON (decimal degrees)
    #[arg(long, value_parser = parse_near, allow_hyphen_values = true)]
    pub near: Option<LatLon>,
    /// Radius for --near, in km
    #[arg(long, default_value_t = 5.0, value_parser = parse_radius)]
    pub radius: f64,
    /// Captured within this box (the web UI's map).
    #[arg(skip)]
    pub within: Option<Area>,
    /// Only content with a location (the web UI's map).
    #[arg(skip)]
    pub located: bool,
}

#[derive(clap::Args, Default)]
pub struct FindArgs {
    #[command(flatten)]
    pub filter: FilterArgs,
    /// Order results by
    #[arg(long, value_enum, default_value_t)]
    pub sort: SortKey,
    /// Reverse the order: latest, largest or Z first
    #[arg(long)]
    pub desc: bool,
    /// Maximum number of results [default: `find.limit` in the config file,
    /// else 50; all with --export, --paths, --hashes or --json]
    #[arg(long)]
    pub limit: Option<usize>,
    /// Print the stored file of each result and nothing else (for piping)
    #[arg(long, conflicts_with = "export")]
    pub paths: bool,
    /// Print the full hash of each result and nothing else, e.g. for
    /// `castle tag NAME -`
    #[arg(long, conflicts_with_all = ["export", "paths"])]
    pub hashes: bool,
    /// Export the results into this directory under their original names
    #[arg(long, value_name = "DIR")]
    pub export: Option<std::path::PathBuf>,
    /// Print the results as JSON (see docs/commands.md)
    #[arg(long, conflicts_with_all = ["export", "paths", "hashes"])]
    pub json: bool,
}

impl From<FilterArgs> for FindArgs {
    fn from(filter: FilterArgs) -> Self {
        FindArgs {
            filter,
            ..Default::default()
        }
    }
}

impl std::ops::Deref for FindArgs {
    type Target = FilterArgs;
    fn deref(&self) -> &FilterArgs {
        &self.filter
    }
}

impl std::ops::DerefMut for FindArgs {
    fn deref_mut(&mut self) -> &mut FilterArgs {
        &mut self.filter
    }
}

#[derive(Serialize)]
pub struct Hit {
    pub hash: String,
    pub size: i64,
    pub kind: String,
    pub mime: Option<String>,
    /// Unix seconds of the first ingest since the last `remove`: what
    /// `--sort added` sorts by.
    pub first_seen: i64,
    pub taken_at: Option<String>,
    /// Source paths as text, sorted (equal texts by their bytes).
    pub paths: Vec<String>,
    /// The exact bytes of `paths`, in lowercase hex, at the same positions:
    /// `None` for a path that its text says exactly. Left out when every
    /// path is (see `SourceRef::path_hex`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths_hex: Option<Vec<Option<String>>>,
    /// Sorted, ignoring case.
    pub tags: Vec<String>,
    /// Where it was captured: as corrected, else as the file says.
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

impl FindArgs {
    /// Results to return: `--limit`, else all when exporting or printing
    /// for a pipe (`--paths`, `--hashes`, `--json`), else 50.
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(
            if self.export.is_some() || self.paths || self.hashes || self.json {
                usize::MAX
            } else {
                crate::config::DEFAULT_FIND_LIMIT
            },
        )
    }
}

/// The SQL of a search and its parameters.
fn search_sql(a: &FindArgs) -> (String, Vec<Value>) {
    let (from, mut args) = filter_sql(a);
    let mut sql = format!(
        "SELECT b.hash, b.size, b.kind, b.mime, {TAKEN}, {LAT}, {LON}, b.first_seen,
                {sort} AS sort_key
         {from}",
        sort = a.sort.sql(),
    );
    // The hash breaks ties, so a longer page of the same search starts the same.
    let dir = if a.desc { "DESC" } else { "ASC" };
    sql.push_str(&format!(
        " ORDER BY sort_key IS NULL, sort_key {dir}, b.hash {dir}"
    ));
    // One more than the limit, to tell whether there are more. With a limit,
    // SQLite keeps only that many rows while sorting, instead of sorting
    // every match (in a large store, in temporary files). Not with `near`,
    // whose exact distance is checked afterwards.
    if a.near.is_none()
        && let Ok(n) = i64::try_from(a.limit().saturating_add(1))
    {
        sql.push_str(" LIMIT ?");
        args.push(Value::Integer(n));
    }
    (sql, args)
}

/// `FROM … WHERE …` of the blobs a search's filters match, and its
/// parameters. `near` is only a bounding box here: the exact distance is
/// up to the caller.
fn filter_sql(a: &FilterArgs) -> (String, Vec<Value>) {
    let mut sql = format!("FROM blobs b {MEDIA_JOIN} WHERE 1");
    if a.no_text {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM text_fts t WHERE t.rowid = b.id AND t.body IS NOT NULL)",
        );
    }
    let mut args: Vec<Value> = Vec::new();
    let mut push = |clause: &str, v: String| {
        sql.push_str(clause);
        args.push(Value::Text(v));
    };

    if let Some(q) = &a.text {
        push(
            " AND b.id IN (SELECT rowid FROM text_fts WHERE text_fts MATCH fts_query(?))",
            q.clone(),
        );
    }
    if let Some(artist) = &a.artist {
        let key = crate::annotate::caseless_key(artist);
        // Match individual names, never JSON punctuation or a pair of artists.
        push(
            " AND b.hash IN (SELECT a.hash FROM audiometa a
             WHERE instr(caseless_key(a.album_artist), ?) > 0",
            key.clone(),
        );
        push(
            " OR EXISTS (SELECT 1 FROM json_each(a.artists) j
              WHERE instr(caseless_key(j.value), ?) > 0))",
            key,
        );
    }
    if let Some(album) = &a.album {
        push(
            " AND b.hash IN (SELECT hash FROM audiometa WHERE instr(caseless_key(album), ?) > 0)",
            crate::annotate::caseless_key(album),
        );
    }
    if let Some(p) = &a.path {
        // instr, not LIKE: `_` and `%` in the query are literal characters.
        push(
            " AND EXISTS (SELECT 1 FROM provenance p WHERE p.hash = b.hash \
             AND instr(unicode_lower(p.path), ?) > 0)",
            p.to_lowercase(),
        );
    }
    if let Some(g) = &a.path_glob {
        // Against the exact bytes (`raw`), so paths that are not UTF-8 match.
        push(
            " AND EXISTS (SELECT 1 FROM provenance p WHERE p.hash = b.hash \
             AND path_glob(?, p.raw))",
            g.pattern().to_string(),
        );
    }
    if let Some(m) = &a.mime {
        // A literal prefix, not a LIKE pattern.
        push(" AND substr(b.mime, 1, length(?)) =", m.clone());
        push(" ?", m.clone());
    }
    if let Some(k) = &a.kind {
        push(" AND b.kind = ?", k.clone());
    }
    for t in &a.tags {
        push(
            " AND EXISTS (SELECT 1 FROM tags t WHERE t.hash = b.hash AND t.tag_key = ?)",
            crate::annotate::search_key(t),
        );
    }
    // Capture time and place: the candidates come from range lookups in the
    // indexes of `media` (what files say, unless corrected) and `corrections`,
    // so a narrow search does not look at every blob.
    //
    // A corrected time can be just a year or a month (`2019`): it stands for
    // that whole period, which matches if it overlaps the one searched. It
    // starts before `--before`, and it ends after `--after` if it starts
    // after it or contains it (`--after 2019-03` is within `2019`).
    if a.after.is_some() || a.before.is_some() {
        let (mut media, mut corrected) = (Vec::new(), Vec::new());
        let (mut media_values, mut corrected_values) = (Vec::new(), Vec::new());
        if let Some(t) = &a.after {
            media.push("taken_at >= ?");
            media_values.push(Value::Text(t.clone()));
            corrected.push("(taken_at >= ? OR substr(?, 1, length(taken_at)) = taken_at)");
            corrected_values.extend([Value::Text(t.clone()), Value::Text(t.clone())]);
        }
        if let Some(t) = &a.before {
            media.push("taken_at < ?");
            media_values.push(Value::Text(t.clone()));
            corrected.push("taken_at < ?");
            corrected_values.push(Value::Text(t.clone()));
        }
        sql.push_str(&candidates(
            &media.join(" AND "),
            &corrected.join(" AND "),
            "taken_at",
        ));
        args.extend(media_values);
        args.extend(corrected_values);
    }
    if let Some(c) = a.near {
        // Conservative bounding box in SQL, exact distance below.
        let b = bounding_box(c.lat, c.lon, a.radius);
        let mut cond = "lat BETWEEN ? AND ?".to_string();
        let mut values = vec![Value::Real(b.lat.0), Value::Real(b.lat.1)];
        match b.lon {
            Some(ranges) => {
                let clauses = vec!["lon BETWEEN ? AND ?"; ranges.len()].join(" OR ");
                cond.push_str(&format!(" AND ({clauses})"));
                for (lo, hi) in ranges {
                    values.extend([lo, hi].map(Value::Real));
                }
            }
            // Any longitude qualifies, but there must be one.
            None => cond.push_str(" AND lon IS NOT NULL"),
        }
        sql.push_str(&candidates(&cond, &cond, "lat"));
        args.extend(values.iter().cloned());
        args.extend(values);
    }
    if let Some(w) = a.within {
        // West east of east: the box wraps across the antimeridian.
        let cond = if w.west <= w.east {
            "lat BETWEEN ? AND ? AND lon BETWEEN ? AND ?"
        } else {
            "lat BETWEEN ? AND ? AND (lon >= ? OR lon <= ?)"
        };
        let values = [w.south, w.north, w.west, w.east].map(Value::Real);
        sql.push_str(&candidates(cond, cond, "lat"));
        args.extend(values.iter().cloned());
        args.extend(values);
    }
    if a.located && a.near.is_none() && a.within.is_none() {
        let cond = "lat IS NOT NULL AND lon IS NOT NULL";
        sql.push_str(&candidates(cond, cond, "lat"));
    }
    (sql, args)
}

/// Run a search. Returns at most `a.limit()` hits and whether more matched.
pub fn search(conn: &Connection, a: &FindArgs) -> Result<(Vec<Hit>, bool)> {
    let (sql, args) = search_sql(a);

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok(Hit {
            hash: r.get(0)?,
            size: r.get(1)?,
            kind: r.get(2)?,
            mime: r.get(3)?,
            taken_at: r.get(4)?,
            paths: Vec::new(),
            paths_hex: None,
            tags: Vec::new(),
            lat: r.get(5)?,
            lon: r.get(6)?,
            first_seen: r.get(7)?,
        })
    })?;

    let mut hits = Vec::new();
    for row in rows {
        let mut hit = row?;
        if let (Some(c), Some(lat), Some(lon)) = (a.near, hit.lat, hit.lon)
            && haversine_km(c.lat, c.lon, lat, lon) > a.radius
        {
            continue;
        }
        if hits.len() >= a.limit() {
            return Ok((hits, true));
        }
        fill_hit(conn, &mut hit)?;
        hits.push(hit);
    }
    Ok((hits, false))
}

/// A hit's paths and tags.
fn fill_hit(conn: &Connection, hit: &mut Hit) -> Result<()> {
    let mut paths_stmt =
        conn.prepare_cached("SELECT path, raw FROM provenance WHERE hash = ?1 ORDER BY path, raw")?;
    let paths = paths_stmt
        .query_map([&hit.hash], |r| {
            let path: String = r.get(0)?;
            let raw: Vec<u8> = r.get(1)?;
            Ok((crate::source_path::hex_if_needed(&path, &raw), path))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (hex, paths): (Vec<_>, Vec<_>) = paths.into_iter().unzip();
    hit.paths = paths;
    hit.paths_hex = hex.iter().any(Option::is_some).then_some(hex);
    hit.tags = db::tags_of(conn, &hit.hash)?;
    Ok(())
}

/// The files with these whole hashes, as a search lists them, in the order
/// given. Hashes not in the index are left out.
pub fn hits_of(conn: &Connection, hashes: &[String]) -> Result<Vec<Hit>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT b.hash, b.size, b.kind, b.mime, {TAKEN}, {LAT}, {LON}, b.first_seen
         FROM blobs b {MEDIA_JOIN} WHERE b.hash = ?1"
    ))?;
    let mut hits = Vec::with_capacity(hashes.len());
    for h in hashes {
        let found = stmt
            .query_row([h], |r| {
                Ok(Hit {
                    hash: r.get(0)?,
                    size: r.get(1)?,
                    kind: r.get(2)?,
                    mime: r.get(3)?,
                    taken_at: r.get(4)?,
                    paths: Vec::new(),
                    paths_hex: None,
                    tags: Vec::new(),
                    lat: r.get(5)?,
                    lon: r.get(6)?,
                    first_seen: r.get(7)?,
                })
            })
            .optional()?;
        if let Some(mut hit) = found {
            fill_hit(conn, &mut hit)?;
            hits.push(hit);
        }
    }
    Ok(hits)
}

impl FilterArgs {
    /// A name can mean several places. Say which one was searched.
    pub fn report_near_place(&self) {
        if let Some(at) = self.near.filter(|at| at.place.is_some()) {
            say!("near {at}, within {} km", self.radius);
        }
    }

    /// Whether any filter other than `path` and `path_glob` narrows the blobs.
    pub fn filters_content(&self) -> bool {
        self.text.is_some()
            || self.no_text
            || self.artist.is_some()
            || self.album.is_some()
            || self.mime.is_some()
            || self.kind.is_some()
            || self.after.is_some()
            || self.before.is_some()
            || !self.tags.is_empty()
            || self.near.is_some()
            || self.within.is_some()
            || self.located
    }
}

/// The hashes of every blob the filters match, `near` by exact distance.
/// Ignores `sort` and `limit`.
pub fn matching_hashes(conn: &Connection, a: &FilterArgs) -> Result<HashSet<String>> {
    let (from, args) = filter_sql(a);
    let mut stmt = conn.prepare(&format!("SELECT b.hash, {LAT}, {LON} {from}"))?;
    let mut rows = stmt.query(params_from_iter(args))?;
    let mut out = HashSet::new();
    while let Some(r) = rows.next()? {
        if let Some(c) = a.near {
            let (lat, lon): (Option<f64>, Option<f64>) = (r.get(1)?, r.get(2)?);
            match (lat, lon) {
                (Some(lat), Some(lon)) if haversine_km(c.lat, c.lon, lat, lon) <= a.radius => {}
                _ => continue,
            }
        }
        out.insert(r.get(0)?);
    }
    Ok(out)
}

/// A period of a timeline: years, months or days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Year,
    Month,
    Day,
}

impl Unit {
    pub fn parse(s: &str) -> Option<Unit> {
        match s {
            "year" => Some(Unit::Year),
            "month" => Some(Unit::Month),
            "day" => Some(Unit::Day),
            _ => None,
        }
    }

    /// Characters of a capture time that name the period: `2019`,
    /// `2019-06`, `2019-06-14`.
    fn len(self) -> i64 {
        match self {
            Unit::Year => 4,
            Unit::Month => 7,
            Unit::Day => 10,
        }
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// `2019`, `2019-06` or `2019-06-14`: a prefix `--after` and `--before` take.
    pub period: String,
    pub count: u64,
}

/// How a search's results spread over time.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Timeline {
    pub unit: Unit,
    /// Periods with results, in order. Periods without are left out.
    pub buckets: Vec<Bucket>,
    /// Results without a capture time.
    pub undated: u64,
    /// Results whose capture time is less precise than `unit`, such as a
    /// correction to just a year on a timeline of months.
    pub imprecise: u64,
}

/// Count a search's results per year, month or day of their capture time
/// (per day in SQLite, added up here): the same files `search` finds (whatever its limit), by the
/// capture time it shows. A time is local, as the camera had it, so its
/// period is the one its digits say, whatever its offset: that is what
/// `--after` and `--before` compare too.
pub fn timeline(conn: &Connection, a: &FilterArgs, unit: Unit) -> Result<Timeline> {
    Ok(by_unit(&day_counts(conn, a)?, unit))
}

/// A timeline of the unit `timeline_unit` picks: one query for both.
pub fn timeline_auto(conn: &Connection, a: &FilterArgs) -> Result<Timeline> {
    let days = day_counts(conn, a)?;
    Ok(by_unit(&days, timeline_unit(a, &days)))
}

/// Results per day of their capture time, in order: `2019-06-14`, or the
/// time itself when it is less precise (`2019`, `2019-06`); None for
/// results without one.
fn day_counts(conn: &Connection, a: &FilterArgs) -> Result<Vec<(Option<String>, u64)>> {
    let (times, args) = capture_times(a);
    let sql = format!(
        "SELECT substr(t, 1, 10) AS day, count(*) FROM ({times}) GROUP BY day ORDER BY day"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)? as u64))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Day counts added up per period of `unit`.
fn by_unit(days: &[(Option<String>, u64)], unit: Unit) -> Timeline {
    let n = unit.len() as usize;
    let mut t = Timeline {
        unit,
        buckets: Vec::new(),
        undated: 0,
        imprecise: 0,
    };
    for (day, count) in days {
        match day.as_deref().map(|d| d.get(..n)) {
            None => t.undated += count,
            Some(None) => t.imprecise += count,
            Some(Some(period)) => match t.buckets.last_mut() {
                // In order, so a period's days are next to each other.
                Some(b) if b.period == period => b.count += count,
                _ => t.buckets.push(Bucket {
                    period: period.to_string(),
                    count: *count,
                }),
            },
        }
    }
    t
}

/// SQL for the capture time `t` of each result `search` finds (whatever its
/// limit), and its arguments.
fn capture_times(a: &FilterArgs) -> (String, Vec<Value>) {
    let (from, mut args) = filter_sql(a);
    // `search` drops what the bounding box of `near` lets in but is farther.
    let near = match a.near {
        Some(c) => {
            args.extend([c.lat, c.lon, a.radius].map(Value::Real));
            "AND NOT (lat IS NOT NULL AND lon IS NOT NULL \
             AND distance_km(?, ?, lat, lon) > ?)"
        }
        None => "",
    };
    let sql = format!(
        "SELECT t FROM (SELECT {TAKEN} AS t, {LAT} AS lat, {LON} AS lon {from}) WHERE 1 {near}"
    );
    (sql, args)
}

/// Days from `--after` to `--before` when both are periods (`2019`,
/// `2019-06`, `2019-06-14`), or None.
fn range_days(after: Option<&str>, before: Option<&str>) -> Option<i64> {
    Some(period_day(before?.trim())? - period_day(after?.trim())?)
}

/// The first day of a period, counted from 1970-01-01; None if it is none.
fn period_day(s: &str) -> Option<i64> {
    let mut parts = s.split('-');
    let num = |p: Option<&str>, len: usize| match p {
        None => Some(1),
        Some(p) if p.len() == len && p.bytes().all(|b| b.is_ascii_digit()) => p.parse::<i64>().ok(),
        Some(_) => None,
    };
    let y = num(parts.next(), 4)?;
    let m = num(parts.next(), 2)?;
    let d = num(parts.next(), 2)?;
    if parts.next().is_some() || !(1..=12).contains(&m) || d < 1 || d > days_in(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in(y: i64, m: i64) -> i64 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a day in the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The unit for `days` of time: days for up to two months, months for up
/// to three years, else years. The web UI's `unitFor` says the same.
fn unit_for_days(days: i64) -> Unit {
    match days {
        ..=0 => Unit::Year,
        1..=62 => Unit::Day,
        63..=1098 => Unit::Month,
        _ => Unit::Year,
    }
}

/// The unit a timeline of a search shows: the finer of the one its date
/// range calls for and the one the span of its results' dates does, so a
/// search narrow for another reason (text, a tag, a place) is not drawn as
/// one bar. Results all on one day show as months, one bar of a year.
///
/// The span is that of the results dated to a day; results dated less
/// precisely (a correction to just a year or a month) do not change it, and
/// are counted apart on a finer timeline. Only when no result has a day do
/// those dated to a month pick between months and years.
fn timeline_unit(a: &FilterArgs, days: &[(Option<String>, u64)]) -> Unit {
    let range =
        range_days(a.after.as_deref(), a.before.as_deref()).map_or(Unit::Year, unit_for_days);
    // The first and last of the results' days, and of their months.
    let dated = |len: usize| {
        let mut them = days
            .iter()
            .filter_map(|(d, _)| period_day(d.as_deref()?.get(..len)?));
        let first = them.next()?;
        Some((first, them.fold(first, i64::max)))
    };
    let span = match dated(Unit::Day.len() as usize) {
        // Days the results cover, the last one too.
        Some((a, b)) => match b - a + 1 {
            1 => Unit::Month,
            days => unit_for_days(days),
        },
        // From the first month's first day to the last month's last.
        None => match dated(Unit::Month.len() as usize) {
            Some((a, b)) if unit_for_days(b + 31 - a) != Unit::Year => Unit::Month,
            _ => Unit::Year,
        },
    };
    range.max(span)
}

pub fn find(store: &Store, conn: &Connection, a: &FindArgs) -> Result<()> {
    a.report_near_place();
    let (hits, truncated) = search(conn, a)?;
    if a.json {
        if hits.is_empty() {
            say!("no matches");
        }
        print_json(&FindReply {
            near_place: a
                .near
                .filter(|at| at.place.is_some())
                .map(|at| at.to_string()),
            hits,
            truncated,
        })?;
        if truncated {
            say!(
                "note: showing the first {} matches; use --limit for more",
                a.limit()
            );
        }
        return Ok(());
    }
    if let Some(dir) = &a.export
        && !hits.is_empty()
    {
        let hashes: Vec<String> = hits.iter().map(|h| h.hash.clone()).collect();
        let exported = crate::export::export_hashes(store, conn, &hashes, dir)?;
        say!("exported {} files to {}", exported.len(), dir.display());
    }
    for hit in hits.iter().filter(|_| a.export.is_none()) {
        if a.paths {
            println!("{}", store.blob_path(&hit.hash).display());
            continue;
        }
        if a.hashes {
            println!("{}", hit.hash);
            continue;
        }
        let first = hit.paths.first().map(String::as_str).unwrap_or("");
        let more = match hit.paths.len() {
            0 | 1 => String::new(),
            n => format!("  (+{} more)", n - 1),
        };
        println!(
            "{}  {:<25}  {:<24}  {first}{more}",
            &hit.hash[..12],
            hit.taken_at.as_deref().unwrap_or("-"),
            hit.mime.as_deref().unwrap_or("-"),
        );
    }
    if hits.is_empty() && !a.paths && !a.hashes {
        say!("no matches");
    }
    if truncated {
        let verb = if a.export.is_some() {
            "exported"
        } else {
            "showing"
        };
        say!(
            "note: {verb} the first {} matches; use --limit for more",
            a.limit()
        );
    }
    Ok(())
}

#[derive(Serialize)]
pub struct FindReply {
    pub hits: Vec<Hit>,
    /// More blobs matched than `limit`.
    pub truncated: bool,
    /// The place `near` named and its coordinates, when it was a name.
    pub near_place: Option<String>,
}

/// Characters of extracted text in a blob's details (`show --json`, the API).
pub const TEXT_CHARS: usize = 20_000;

#[derive(Serialize)]
pub struct BlobReply {
    #[serde(flatten)]
    pub info: BlobInfo,
    /// The name `castle export` would give it, as text (`\xNN` for bytes
    /// that are not UTF-8).
    pub name: String,
    /// The name's exact bytes in hex, only when `name` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_hex: Option<String>,
    /// Photos that look like it, closest first (`castle dups --similar`).
    pub similar: Vec<SimilarPhoto>,
    /// Whether OCR could read it; None for files it never reads (types it
    /// does not know, PDFs with a text layer).
    pub ocr: Option<OcrState>,
}

#[derive(Serialize)]
pub struct OcrState {
    /// `pdf` or `image`.
    pub source: &'static str,
    /// OCRed before: its text is kept, and it is not OCRed again.
    pub kept: bool,
}

fn ocr_state(
    store: &Store,
    conn: &Connection,
    hash: &str,
    mime: Option<&str>,
) -> Result<Option<OcrState>> {
    let Some(source) = mime.and_then(crate::ocr::source_of) else {
        return Ok(None);
    };
    let kept = store.ocr_path(hash).exists();
    if source == crate::ocr::Source::Pdf && !kept && db::has_text(conn, hash)? {
        return Ok(None);
    }
    Ok(Some(OcrState {
        source: match source {
            crate::ocr::Source::Pdf => "pdf",
            crate::ocr::Source::Image => "image",
        },
        kept,
    }))
}

/// Similar photos shown with a blob's details.
const SIMILAR_SHOWN: usize = 12;

pub fn blob_reply(store: &Store, conn: &Connection, hash: &str) -> Result<BlobReply> {
    let info = blob_info(conn, hash, TEXT_CHARS)?;
    let (name, _) = crate::export::export_name(store, conn, hash)?;
    let (name, name_hex) = crate::source_path::text_and_hex(std::path::Path::new(&name));
    let similar = similar_to(conn, hash, crate::phash::DEFAULT_THRESHOLD, SIMILAR_SHOWN)?;
    let ocr = ocr_state(store, conn, hash, info.mime.as_deref())?;
    Ok(BlobReply {
        info,
        name,
        name_hex,
        similar,
        ocr,
    })
}

#[derive(Serialize)]
pub struct SourceRef {
    pub device: String,
    /// As text: valid UTF-8 as it is, every other byte as `\xNN`.
    pub path: String,
    /// The path's exact bytes in lowercase hex, only when `path` does not
    /// say them exactly (`source_path::hex_if_needed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_hex: Option<String>,
}

impl SourceRef {
    /// From a row of `SOURCE_COLUMNS`.
    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<SourceRef> {
        let path: String = r.get(1)?;
        let raw: Vec<u8> = r.get(2)?;
        Ok(SourceRef {
            device: r.get(0)?,
            path_hex: crate::source_path::hex_if_needed(&path, &raw),
            path,
        })
    }
}

/// The columns of `provenance` that `SourceRef::from_row` reads.
const SOURCE_COLUMNS: &str = "device, path, raw";

/// Everything the index knows about one blob.
#[derive(Serialize)]
pub struct BlobInfo {
    pub hash: String,
    pub size: i64,
    pub kind: String,
    pub mime: Option<String>,
    /// Unix seconds of the first ingest.
    pub first_seen: i64,
    pub taken_at: Option<String>,
    /// Where `taken_at` came from: `exif`, `metadata` (videos, PDFs), `filename`
    /// or `corrected` (set by hand).
    pub taken_source: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Whether `lat` and `lon` were set by hand.
    pub location_corrected: bool,
    /// What the file's metadata says, where it was corrected.
    pub found: Option<Found>,
    /// Camera make and model, joined.
    pub camera: Option<String>,
    /// Sorted, ignoring case.
    pub tags: Vec<String>,
    /// Sorted by device, then path, then the path's bytes.
    pub sources: Vec<SourceRef>,
    /// What a document or book says about itself (EPUB, FB2 metadata).
    pub doc: Option<crate::books::DocMeta>,
    pub audio: Option<crate::audio::AudioMeta>,
    /// The start of the extracted text, at most the requested length.
    pub text: Option<String>,
    /// Whether the extracted text goes on after `text`.
    pub text_truncated: bool,
}

/// The capture time and location a file's metadata gives, for a blob whose
/// metadata was corrected.
#[derive(Serialize, Default)]
pub struct Found {
    pub taken_at: Option<String>,
    pub taken_source: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// Look up one blob by hash prefix, with up to `text_chars` characters of its
/// extracted text.
pub fn blob_info(conn: &Connection, prefix: &str, text_chars: usize) -> Result<BlobInfo> {
    let hash = db::resolve(conn, prefix)?;
    let (size, kind, mime, first_seen) = conn.query_row(
        "SELECT size, kind, mime, first_seen FROM blobs WHERE hash = ?1",
        [&hash],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let media = conn
        .query_row(
            "SELECT taken_at, taken_source, lat, lon, make, model FROM media WHERE hash = ?1",
            [&hash],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let (found_taken_at, found_source, found_lat, found_lon, make, model) =
        media.unwrap_or_default();
    let ann = db::annotations_of(conn, &hash)?;
    let corrected = ann.taken_at.is_some() || ann.location.is_some();
    let found = corrected.then(|| Found {
        taken_at: found_taken_at.clone(),
        taken_source: found_source.clone(),
        lat: found_lat,
        lon: found_lon,
    });
    let (taken_at, taken_source) = match ann.taken_at {
        Some(t) => (Some(t), Some("corrected".to_string())),
        None => (found_taken_at, found_source),
    };
    let (lat, lon) = match ann.location {
        Some(l) => (Some(l.lat), Some(l.lon)),
        None => (found_lat, found_lon),
    };
    let camera = [make, model]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");

    let mut stmt = conn.prepare(&format!(
        "SELECT {SOURCE_COLUMNS} FROM provenance WHERE hash = ?1 ORDER BY device, path, raw"
    ))?;
    let sources = stmt
        .query_map([&hash], SourceRef::from_row)?
        .collect::<rusqlite::Result<_>>()?;

    let body: Option<String> = conn
        .query_row(
            "SELECT body FROM text_fts WHERE rowid = (SELECT id FROM blobs WHERE hash = ?1)",
            [&hash],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let doc = db::docmeta_of(conn, &hash)?;
    let audio = db::audiometa_of(conn, &hash)?;
    let (text, text_truncated) = match body {
        Some(body) => {
            let text: String = body.chars().take(text_chars).collect();
            let truncated = text.len() < body.len();
            (Some(text), truncated)
        }
        None => (None, false),
    };

    Ok(BlobInfo {
        hash,
        size,
        kind,
        mime,
        first_seen,
        taken_at,
        taken_source,
        lat,
        lon,
        location_corrected: ann.location.is_some(),
        found,
        camera: (!camera.is_empty()).then_some(camera),
        tags: ann.tags,
        sources,
        doc,
        audio,
        text,
        text_truncated,
    })
}

/// One value as compact JSON on a line of its own, on stdout.
pub fn print_json(value: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

/// `show --json`: the API's details of a blob, and where it is stored.
#[derive(Serialize)]
struct ShowReply {
    #[serde(flatten)]
    blob: BlobReply,
    /// The blob's file, as text, and in hex only when the text is not exact.
    stored_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stored_at_hex: Option<String>,
}

pub fn show_json(store: &Store, conn: &Connection, prefix: &str) -> Result<()> {
    let hash = db::resolve(conn, prefix)?;
    let (stored_at, stored_at_hex) = crate::source_path::text_and_hex(&store.blob_path(&hash));
    print_json(&ShowReply {
        blob: blob_reply(store, conn, &hash)?,
        stored_at,
        stored_at_hex,
    })
}

pub fn show(store: &Store, conn: &Connection, prefix: &str) -> Result<()> {
    let b = blob_info(conn, prefix, 300)?;
    println!("hash        {}", b.hash);
    println!("stored at   {}", store.blob_path(&b.hash).display());
    println!("size        {} ({} bytes)", human_bytes(b.size), b.size);
    println!("mime        {}", b.mime.as_deref().unwrap_or("-"));
    println!("ingested    {} (unix)", b.first_seen);

    if !b.tags.is_empty() {
        println!("tags        {}", b.tags.join(", "));
    }
    if b.taken_at.is_some() || b.lat.is_some() || b.camera.is_some() {
        let found = b.found.as_ref();
        let source = match b.taken_source.as_deref() {
            Some("corrected") => {
                let from = found.and_then(|f| f.taken_source.as_deref());
                let from = from.map(|s| format!(" from {s}")).unwrap_or_default();
                let was = match found.and_then(|f| f.taken_at.as_deref()) {
                    Some(t) => format!("the file says {t}{from}"),
                    None => "the file has none".to_string(),
                };
                format!(" (set by hand; {was})")
            }
            Some(s) => format!(" (from {s})"),
            None => String::new(),
        };
        // A document's own date, as the web UI calls it; a photo's or
        // video's capture time.
        let label = if b.kind == "document" {
            "date"
        } else {
            "taken at"
        };
        println!(
            "{label:<12}{}{source}",
            b.taken_at.as_deref().unwrap_or("-")
        );
        if let (Some(lat), Some(lon)) = (b.lat, b.lon) {
            let note = if b.location_corrected {
                match found.and_then(|f| Some((f.lat?, f.lon?))) {
                    Some((lat, lon)) => format!(" (set by hand; the file says {lat:.6},{lon:.6})"),
                    None => " (set by hand; the file has none)".to_string(),
                }
            } else {
                String::new()
            };
            println!("location    {lat:.6},{lon:.6}{note}");
        }
        if let Some(camera) = &b.camera {
            println!("camera      {camera}");
        }
    }

    if let Some(d) = &b.doc {
        let lines = [
            ("title", d.title.clone()),
            ("author", d.authors_joined()),
            ("published", d.published.clone()),
            ("created", d.created.clone()),
            ("modified", d.modified.clone()),
            ("publisher", d.publisher.clone()),
            ("language", d.language.clone()),
            ("isbn", d.isbn.clone()),
            ("identifier", d.identifier.clone()),
            (
                "subjects",
                (!d.subjects.is_empty()).then(|| d.subjects.join(", ")),
            ),
        ];
        for (label, value) in lines {
            if let Some(v) = value {
                println!("{label:<12}{v}");
            }
        }
        if let Some(desc) = &d.description {
            let short: String = desc.chars().take(300).collect();
            let more = if short.len() < desc.len() { "…" } else { "" };
            println!("description:\n{short}{more}");
        }
    }

    if let Some(a) = &b.audio {
        let list = |v: &[String]| (!v.is_empty()).then(|| v.join("; "));
        let number = |n: Option<u32>| n.map(|n| n.to_string());
        for (label, value) in [
            ("title", a.title.clone()),
            ("artist", list(&a.artists)),
            ("album", a.album.clone()),
            ("album artist", a.album_artist.clone()),
            ("track", number(a.track)),
            ("track total", number(a.track_total)),
            ("disc", number(a.disc)),
            ("disc total", number(a.disc_total)),
            ("released", a.released.clone()),
            ("genre", list(&a.genres)),
            ("composer", list(&a.composers)),
            ("comment", a.comment.clone()),
            (
                "duration",
                a.duration_ms
                    .map(|ms| format!("{}.{:03} s", ms / 1000, ms % 1000)),
            ),
        ] {
            if let Some(v) = value {
                // Tags can contain terminal escape sequences.
                println!("{label:<13}{}", v.replace(char::is_control, "�"));
            }
        }
    }

    println!("ingested from:");
    for s in &b.sources {
        println!("  {}:{}", s.device, s.path);
    }
    if let Some(text) = b.text {
        println!("text:\n{text}{}", if b.text_truncated { "…" } else { "" });
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Group {
    /// A kind or a MIME type.
    pub name: String,
    pub count: i64,
    pub bytes: i64,
}

#[derive(Serialize)]
pub struct Stats {
    /// Ingested source files, and their total size.
    pub sources: i64,
    pub source_bytes: i64,
    /// Stored blobs, and their total size.
    pub blobs: i64,
    pub blob_bytes: i64,
    pub by_kind: Vec<Group>,
    pub images: Coverage,
    pub videos: Coverage,
    pub documents: i64,
    pub documents_with_text: i64,
    /// Documents with a date, and how many of them got it from the file name.
    pub documents_with_date: i64,
    pub documents_date_from_name: i64,
    pub texts: i64,
    pub texts_indexed: i64,
    /// The 12 largest MIME types by total size; `unknown` for none.
    pub top_types: Vec<Group>,
}

/// How many photos or videos have a capture time and a location.
#[derive(Serialize)]
pub struct Coverage {
    pub count: i64,
    pub with_time: i64,
    /// Of `with_time`, how many got it from the file name.
    pub time_from_name: i64,
    pub with_gps: i64,
}

pub fn stats_of(conn: &Connection) -> Result<Stats> {
    let one = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
    let with_text = |kind: &str| -> rusqlite::Result<i64> {
        conn.query_row(
            "SELECT count(*) FROM blobs b JOIN text_fts t ON t.rowid = b.id
             WHERE b.kind = ?1 AND t.body IS NOT NULL",
            [kind],
            |r| r.get(0),
        )
    };
    let coverage = |kind: &str| -> rusqlite::Result<Coverage> {
        conn.query_row(
            &format!(
                "SELECT count(*),
                        count({TAKEN}),
                        count(CASE WHEN c.taken_at IS NULL AND mf.taken_source = 'filename'
                              THEN 1 END),
                        count({LAT})
                 FROM blobs b {MEDIA_JOIN} WHERE b.kind = ?1"
            ),
            [kind],
            |r| {
                Ok(Coverage {
                    count: r.get(0)?,
                    with_time: r.get(1)?,
                    time_from_name: r.get(2)?,
                    with_gps: r.get(3)?,
                })
            },
        )
    };
    let groups = |sql: &str| -> Result<Vec<Group>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(Group {
                name: r.get(0)?,
                count: r.get(1)?,
                bytes: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let documents = coverage("document")?;
    Ok(Stats {
        sources: one("SELECT count(*) FROM provenance")?,
        source_bytes: one("SELECT coalesce(sum(size), 0) FROM provenance")?,
        blobs: one("SELECT count(*) FROM blobs")?,
        blob_bytes: one("SELECT coalesce(sum(size), 0) FROM blobs")?,
        by_kind: groups("SELECT kind, count(*), sum(size) FROM blobs GROUP BY 1 ORDER BY 3 DESC")?,
        images: coverage("image")?,
        videos: coverage("video")?,
        documents: documents.count,
        documents_with_text: with_text("document")?,
        documents_with_date: documents.with_time,
        documents_date_from_name: documents.time_from_name,
        texts: one("SELECT count(*) FROM blobs WHERE kind = 'text'")?,
        texts_indexed: with_text("text")?,
        top_types: groups(
            "SELECT coalesce(mime, 'unknown'), count(*), sum(size) FROM blobs
             GROUP BY 1 ORDER BY 3 DESC LIMIT 12",
        )?,
    })
}

pub fn stats(conn: &Connection) -> Result<()> {
    let s = stats_of(conn)?;
    let (files, disk, blobs, unique) = (s.sources, s.source_bytes, s.blobs, s.blob_bytes);
    println!("sources         {files:>10}  {:>10}", human_bytes(disk));
    println!("stored blobs    {blobs:>10}  {:>10}", human_bytes(unique));
    println!(
        "duplicates      {:>10}  {:>10}  ({:.1}% of bytes)",
        files - blobs,
        human_bytes(disk - unique),
        if disk > 0 {
            100.0 * (disk - unique) as f64 / disk as f64
        } else {
            0.0
        }
    );

    println!("\nby kind:");
    for g in &s.by_kind {
        println!(
            "  {:<12}  {:>10}  {:>10}",
            g.name,
            g.count,
            human_bytes(g.bytes)
        );
    }

    println!();
    for (name, c) in [("images", &s.images), ("videos", &s.videos)] {
        println!("{name:<16}{:>10}", c.count);
        println!(
            "  with time     {:>10}  ({} from filename)",
            c.with_time, c.time_from_name
        );
        println!("  with GPS      {:>10}", c.with_gps);
    }
    println!("documents       {:>10}", s.documents);
    println!("  with text     {:>10}", s.documents_with_text);
    println!(
        "  with date     {:>10}  ({} from filename)",
        s.documents_with_date, s.documents_date_from_name
    );
    println!("text files      {:>10}", s.texts);
    println!("  indexed       {:>10}", s.texts_indexed);

    println!("\ntop types by size:");
    for g in &s.top_types {
        println!(
            "  {:<32} {:>8}  {:>10}",
            g.name,
            g.count,
            human_bytes(g.bytes)
        );
    }
    Ok(())
}

/// Content ingested from more than one path.
#[derive(Serialize)]
pub struct Dup {
    pub hash: String,
    pub size: i64,
    pub copies: i64,
    /// Sorted by path, then device, then the path's bytes.
    pub sources: Vec<SourceRef>,
}

/// The `limit` duplicates that waste the most bytes, most first.
pub fn dups_of(conn: &Connection, limit: usize) -> Result<Vec<Dup>> {
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.size, count(*) AS n FROM provenance p JOIN blobs b USING (hash)
         GROUP BY b.hash HAVING n > 1 ORDER BY (n - 1) * b.size DESC LIMIT ?1",
    )?;
    let mut paths_stmt = conn.prepare(&format!(
        "SELECT {SOURCE_COLUMNS} FROM provenance WHERE hash = ?1 ORDER BY path, device, raw"
    ))?;
    let rows = stmt
        .query_map(params![i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(hash, size, copies)| {
            let sources = paths_stmt
                .query_map([&hash], SourceRef::from_row)?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Dup {
                hash,
                size,
                copies,
                sources,
            })
        })
        .collect()
}

pub fn dups(conn: &Connection, limit: usize) -> Result<()> {
    let dups = dups_of(conn, limit)?;
    if dups.is_empty() {
        println!("no duplicates");
    }
    for d in dups {
        println!(
            "{}  {} copies × {}  (wasted {})",
            &d.hash[..12],
            d.copies,
            human_bytes(d.size),
            human_bytes((d.copies - 1) * d.size)
        );
        for s in &d.sources {
            println!("    {}:{}", s.device, s.path);
        }
    }
    Ok(())
}

/// A photo like others, from `similar_of` or `similar_to`.
#[derive(Serialize)]
pub struct SimilarPhoto {
    pub hash: String,
    pub size: i64,
    pub mime: Option<String>,
    pub taken_at: Option<String>,
    pub has_location: bool,
    pub tags: Vec<String>,
    /// All sources, even when the grid requests just the first.
    pub path_count: i64,
    /// Bits in which its perceptual hash differs from the first photo's of
    /// its group (or from the photo it is like).
    pub distance: u32,
    /// Sorted by device, then path, then the path's bytes.
    pub sources: Vec<SourceRef>,
}

/// Every photo with a perceptual hash: (hash, phash, size).
pub type PhotoRows = Vec<(String, u64, i64)>;

pub fn phashes(conn: &Connection) -> Result<PhotoRows> {
    let mut stmt =
        conn.prepare("SELECT p.hash, p.phash, b.size FROM phash p JOIN blobs b USING (hash)")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// SQLite treats a negative LIMIT as unlimited. The CLI and the details
// panel keep all paths, while the comparison grid needs only the first.
const ALL_SOURCES: i64 = -1;

fn sources_of(conn: &Connection, hash: &str, limit: i64) -> Result<Vec<SourceRef>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {SOURCE_COLUMNS} FROM provenance WHERE hash = ?1 ORDER BY device, path, raw LIMIT ?2"
    ))?;
    let rows = stmt
        .query_map(params![hash, limit], SourceRef::from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn similar_photo(
    conn: &Connection,
    row: &(String, u64, i64),
    to: u64,
    source_limit: i64,
) -> Result<SimilarPhoto> {
    let (mime, taken_at, has_location, path_count) = conn
        .prepare_cached(&format!(
            "SELECT b.mime, {TAKEN}, {LAT} IS NOT NULL,
                    (SELECT count(*) FROM provenance WHERE hash = b.hash)
             FROM blobs b {MEDIA_JOIN} WHERE b.hash = ?1"
        ))?
        .query_row([&row.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    Ok(SimilarPhoto {
        hash: row.0.clone(),
        size: row.2,
        mime,
        taken_at,
        has_location,
        path_count,
        tags: db::tags_of(conn, &row.0)?,
        distance: phash::distance(row.1, to),
        sources: sources_of(conn, &row.0, source_limit)?,
    })
}

/// Up to `limit` groups of photos whose perceptual hashes are within
/// `threshold` bits of each other (`phash::groups`), largest groups first.
/// In a group, the largest file comes first.
pub fn similar_of(
    conn: &Connection,
    threshold: u32,
    limit: usize,
) -> Result<Vec<Vec<SimilarPhoto>>> {
    Ok(PhotoGroups::new(phashes(conn)?, threshold)
        .page(conn, 0, limit, usize::MAX, ALL_SOURCES)?
        .groups
        .into_iter()
        .map(|group| group.photos)
        .collect())
}

#[derive(Serialize)]
pub struct SimilarPage {
    pub total: usize,
    pub groups: Vec<SimilarGroup>,
}

#[derive(Serialize)]
pub struct SimilarGroup {
    pub total: usize,
    pub photos: Vec<SimilarPhoto>,
}

/// The grouping depends only on these rows and the threshold. Paths and
/// MIME types are always read from the current index.
pub struct PhotoGroups {
    rows: PhotoRows,
    threshold: u32,
    groups: Vec<Vec<usize>>,
}

impl PhotoGroups {
    pub fn matches(&self, rows: &PhotoRows, threshold: u32) -> bool {
        self.threshold == threshold && self.rows == *rows
    }

    pub fn new(rows: PhotoRows, threshold: u32) -> Self {
        let hashes: Vec<u64> = rows.iter().map(|r| r.1).collect();
        let mut groups = phash::groups(&hashes, threshold);
        for g in &mut groups {
            g.sort_by(|&a, &b| rows[b].2.cmp(&rows[a].2).then(rows[a].0.cmp(&rows[b].0)));
        }
        groups.sort_by(|a, b| {
            let bytes = |g: &[usize]| g.iter().map(|&i| rows[i].2).sum::<i64>();
            b.len()
                .cmp(&a.len())
                .then(bytes(b).cmp(&bytes(a)))
                .then(rows[a[0]].0.cmp(&rows[b[0]].0))
        });
        Self {
            rows,
            threshold,
            groups,
        }
    }

    /// Call under the same lock as the read that matched these rows.
    /// A chain can span most of the collection, so limit metadata lookups.
    pub fn page(
        &self,
        conn: &Connection,
        offset: usize,
        limit: usize,
        photo_limit: usize,
        source_limit: i64,
    ) -> Result<SimilarPage> {
        let mut groups = Vec::new();
        for g in self.groups.iter().skip(offset).take(limit) {
            let first = self.rows[g[0]].1;
            let photos = g
                .iter()
                .take(photo_limit)
                .map(|&i| similar_photo(conn, &self.rows[i], first, source_limit))
                .collect::<Result<_>>()?;
            groups.push(SimilarGroup {
                total: g.len(),
                photos,
            });
        }
        Ok(SimilarPage {
            total: self.groups.len(),
            groups,
        })
    }
}

/// Up to `limit` photos within `threshold` bits of the one with hash `hash`,
/// closest first, then largest; empty for a blob without a perceptual hash.
/// Only the matches are read beyond their perceptual hash.
pub fn similar_to(
    conn: &Connection,
    hash: &str,
    threshold: u32,
    limit: usize,
) -> Result<Vec<SimilarPhoto>> {
    let own: Option<i64> = conn
        .prepare_cached("SELECT phash FROM phash WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    let Some(own) = own.map(|p| p as u64) else {
        return Ok(Vec::new());
    };
    let mut close = Vec::new();
    let mut stmt = conn.prepare("SELECT phash, hash FROM phash")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let p = r.get::<_, i64>(0)? as u64;
        if phash::distance(p, own) <= threshold {
            let h: String = r.get(1)?;
            if h != hash {
                close.push((h, p));
            }
        }
    }
    let mut size_stmt = conn.prepare_cached("SELECT size FROM blobs WHERE hash = ?1")?;
    let mut close = close
        .into_iter()
        .map(|(h, p)| {
            let size: i64 = size_stmt.query_row([&h], |r| r.get(0))?;
            Ok((h, p, size))
        })
        .collect::<Result<Vec<_>>>()?;
    close.sort_by(|a, b| {
        phash::distance(a.1, own)
            .cmp(&phash::distance(b.1, own))
            .then(b.2.cmp(&a.2))
            .then(a.0.cmp(&b.0))
    });
    close.truncate(limit);
    close
        .iter()
        .map(|r| similar_photo(conn, r, own, ALL_SOURCES))
        .collect()
}

pub fn similar(conn: &Connection, threshold: u32, limit: usize) -> Result<()> {
    let groups = similar_of(conn, threshold, limit)?;
    if groups.is_empty() {
        println!("no similar photos");
    }
    for g in groups {
        println!("{} similar photos", g.len());
        for p in &g {
            let source = p
                .sources
                .first()
                .map(|s| format!("{}:{}", s.device, s.path))
                .unwrap_or_default();
            let more = match p.sources.len() {
                0 | 1 => String::new(),
                n => format!("  (+{} more)", n - 1),
            };
            println!(
                "    {}  {:>2} bits  {:>9}  {source}{more}",
                &p.hash[..12],
                p.distance,
                human_bytes(p.size),
            );
        }
    }
    Ok(())
}

const EARTH_RADIUS_KM: f64 = 6371.0;

struct BoundingBox {
    lat: (f64, f64),
    /// Longitude ranges, split at the antimeridian; None when every longitude
    /// can be within range (the circle contains a pole).
    lon: Option<Vec<(f64, f64)>>,
}

/// The smallest latitude/longitude box containing every point within
/// `radius_km` of (lat, lon) on a sphere, widened slightly for rounding.
fn bounding_box(lat: f64, lon: f64, radius_km: f64) -> BoundingBox {
    const MARGIN: f64 = 1e-6;
    let d = (radius_km / EARTH_RADIUS_KM).max(0.0);
    let dlat = d.to_degrees() + MARGIN;
    let (lat_lo, lat_hi) = (lat - dlat, lat + dlat);
    if lat_lo <= -90.0 || lat_hi >= 90.0 || d >= std::f64::consts::FRAC_PI_2 {
        return BoundingBox {
            lat: (lat_lo.max(-90.0), lat_hi.min(90.0)),
            lon: None,
        };
    }
    let ratio = d.sin() / lat.to_radians().cos();
    if ratio >= 1.0 {
        return BoundingBox {
            lat: (lat_lo, lat_hi),
            lon: None,
        };
    }
    let dlon = ratio.asin().to_degrees() + MARGIN;
    let (lo, hi) = (lon - dlon, lon + dlon);
    let ranges = if lo < -180.0 {
        vec![(lo + 360.0, 180.0), (-180.0, hi)]
    } else if hi > 180.0 {
        vec![(lo, 180.0), (-180.0, hi - 360.0)]
    } else {
        vec![(lo, hi)]
    };
    BoundingBox {
        lat: (lat_lo, lat_hi),
        lon: Some(ranges),
    }
}

pub(crate) fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    // Rounding can push `a` just above 1 for antipodal points; asin would be NaN.
    2.0 * EARTH_RADIUS_KM * a.clamp(0.0, 1.0).sqrt().asin()
}

pub fn human_bytes(n: i64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v.abs() >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::Analysis;

    /// (source path, MIME type, optional (lat, lon))
    type Fixture<'a> = (&'a str, &'a str, Option<(f64, f64)>);

    fn index_with(files: &[Fixture]) -> Connection {
        let conn = db::memory().unwrap();
        for (i, (path, mime, geo)) in files.iter().enumerate() {
            let hash = format!("{:064x}", i + 1);
            let media = geo.map(|(lat, lon)| crate::extract::Media {
                taken_at: Some("2020-01-01T00:00:00".into()),
                lat: Some(lat),
                lon: Some(lon),
                ..Default::default()
            });
            let a = Analysis {
                mime: Some(mime.to_string()),
                kind: crate::extract::kind_of(Some(mime)),
                media,
                text: None,
                phash: None,
                doc: None,
                audio: None,
            };
            db::put_blob(&conn, &hash, 1, &a, 1).unwrap();
            db::add_provenance(
                &conn,
                &db::Source {
                    device: "d",
                    path,
                    raw: path.as_bytes(),
                    hash: &hash,
                    size: 1,
                    mtime: None,
                    mtime_ns: None,
                    at: 1,
                    seq: i as u64 + 1,
                },
            )
            .unwrap();
        }
        conn
    }

    fn found(conn: &Connection, a: FindArgs) -> Vec<String> {
        let a = FindArgs {
            limit: Some(100),
            ..a
        };
        let mut paths: Vec<String> = search(conn, &a)
            .unwrap()
            .0
            .into_iter()
            .flat_map(|h| h.paths)
            .collect();
        paths.sort();
        paths
    }

    /// First paths of the hits, in the order `search` returns them.
    fn ordered(conn: &Connection, sort: SortKey, desc: bool) -> Vec<String> {
        let a = FindArgs {
            sort,
            desc,
            ..Default::default()
        };
        search(conn, &a)
            .unwrap()
            .0
            .into_iter()
            .map(|h| h.paths[0].clone())
            .collect()
    }

    #[test]
    fn audio_searches_titles_artists_and_albums_without_counting_tags_as_text() {
        let conn = index_with(&[
            ("/song.mp3", "audio/mpeg", None),
            ("/other.mp3", "audio/mpeg", None),
        ]);
        let hash = format!("{:064x}", 1);
        let mut a = Analysis {
            mime: Some("audio/mpeg".into()),
            kind: "audio",
            media: None,
            text: None,
            phash: None,
            doc: None,
            audio: Some(crate::audio::AudioMeta {
                title: Some("Lighthouse".into()),
                artists: vec!["Ada Quill".into(), "Straße 50%_".into()],
                album_artist: Some("The Chorus".into()),
                album: Some("HÄFEN_% Harbour".into()),
                ..Default::default()
            }),
        };
        db::put_blob(&conn, &hash, 1, &a, 1).unwrap();
        a.audio = Some(crate::audio::AudioMeta {
            album: Some("HäfenXY Harbour".into()),
            ..Default::default()
        });
        db::put_blob(&conn, &format!("{:064x}", 2), 1, &a, 1).unwrap();
        let text = |q: &str| {
            found(
                &conn,
                FilterArgs {
                    text: Some(q.into()),
                    ..Default::default()
                }
                .into(),
            )
        };
        for q in [
            "lighthouse",
            "title:lighthouse",
            "author:quill",
            "author:straße",
            "author:chorus",
            "album:harbour AND quill",
        ] {
            assert_eq!(text(q), ["/song.mp3"], "{q}");
        }
        assert_eq!(text("album:harbour"), ["/other.mp3", "/song.mp3"]);
        assert!(text("album:lighthouse OR title:quill OR body:harbour").is_empty());
        assert!(!db::has_text(&conn, &hash).unwrap());
        db::set_text(&conn, &hash, Some("fox")).unwrap();
        assert_eq!(text("fox AND album:harbour"), ["/song.mp3"]);
        db::set_text(&conn, &hash, None).unwrap();
        assert_eq!(
            text("title:lighthouse AND author:quill AND album:harbour"),
            ["/song.mp3"]
        );

        let filter = |artist: Option<&str>, album: Option<&str>| FilterArgs {
            artist: artist.map(Into::into),
            album: album.map(Into::into),
            ..Default::default()
        };
        for artist in ["uil", "RASSE 50%_", "CHOR"] {
            let f = filter(Some(artist), None);
            assert!(f.filters_content());
            assert_eq!(found(&conn, f.into()), ["/song.mp3"]);
        }
        for artist in ["A_a", "Q%ll", "Quill; Straße", r#"",""#] {
            assert!(found(&conn, filter(Some(artist), None).into()).is_empty());
        }
        let mut f = filter(None, Some("äfen_%"));
        assert!(f.filters_content());
        assert_eq!(matching_hashes(&conn, &f).unwrap(), HashSet::from([hash]));
        f.artist = Some("Chorus".into());
        f.no_text = true;
        f.kind = Some("audio".into());
        assert_eq!(matching_hashes(&conn, &f).unwrap().len(), 1);
        f.kind = Some("document".into());
        assert!(found(&conn, f.into()).is_empty());
        assert!(found(&conn, filter(Some("Quill"), Some("XY")).into()).is_empty());
    }

    #[test]
    fn audio_filters_match_composed_and_decomposed_accents_in_either_direction() {
        let conn = index_with(&[
            ("/a.mp3", "audio/mpeg", None),
            ("/b.mp3", "audio/mpeg", None),
        ]);
        for (id, artist, band, album) in [
            (1, "Zoë Märl", "Trío", "Café"),
            (2, "Zoe\u{308} Ma\u{308}rl", "Tri\u{301}o", "Cafe\u{301}"),
        ] {
            let a = Analysis {
                mime: Some("audio/mpeg".into()),
                kind: "audio",
                media: None,
                text: None,
                phash: None,
                doc: None,
                audio: Some(crate::audio::AudioMeta {
                    artists: vec![artist.into()],
                    album_artist: Some(band.into()),
                    album: Some(album.into()),
                    ..Default::default()
                }),
            };
            db::put_blob(&conn, &format!("{id:064x}"), 1, &a, 1).unwrap();
        }
        for artist in ["ZOË", "ZOE\u{308}", "TRÍO", "TRI\u{301}O"] {
            let f = FilterArgs {
                artist: Some(artist.into()),
                ..Default::default()
            };
            assert_eq!(found(&conn, f.into()), ["/a.mp3", "/b.mp3"], "{artist}");
        }
        for album in ["CAFÉ", "CAFE\u{301}"] {
            let f = FilterArgs {
                album: Some(album.into()),
                ..Default::default()
            };
            assert_eq!(found(&conn, f.into()), ["/a.mp3", "/b.mp3"], "{album}");
        }
    }

    #[test]
    fn books_are_found_by_title_and_author_with_or_without_text() {
        let conn = index_with(&[
            ("/b/open.epub", "application/epub+zip", None),
            ("/b/locked.epub", "application/epub+zip", None),
        ]);
        let book = |title: &str, author: &str, text: Option<&str>| Analysis {
            mime: Some("application/epub+zip".into()),
            kind: "document",
            media: None,
            text: text.map(Into::into),
            phash: None,
            audio: None,
            doc: Some(crate::books::DocMeta {
                title: Some(title.into()),
                authors: vec![author.into()],
                ..Default::default()
            }),
        };
        let (open, locked) = (format!("{:064x}", 1), format!("{:064x}", 2));
        let a = book("Harbour Lights", "Ada Quill", Some("gulls over the pier"));
        db::put_blob(&conn, &open, 1, &a, 1).unwrap();
        let a = book("Salt Winds", "Tom Ink", None);
        db::put_blob(&conn, &locked, 1, &a, 1).unwrap();

        let text = |q: &str| {
            found(
                &conn,
                FilterArgs {
                    text: Some(q.into()),
                    ..Default::default()
                }
                .into(),
            )
        };
        assert_eq!(text("salt"), ["/b/locked.epub"]);
        assert_eq!(text("author:quill"), ["/b/open.epub"]);
        assert_eq!(text("title:quill"), Vec::<String>::new());
        assert_eq!(text("gulls"), ["/b/open.epub"]);
        // Words of the title are not the book's text.
        let no_text = FilterArgs {
            no_text: true,
            ..Default::default()
        };
        assert_eq!(found(&conn, no_text.into()), ["/b/locked.epub"]);
        assert_eq!(stats_of(&conn).unwrap().documents_with_text, 1);

        let info = blob_info(&conn, &locked, 100).unwrap();
        assert_eq!(info.text, None);
        let doc = info.doc.unwrap();
        assert_eq!(
            (doc.title.as_deref(), doc.authors),
            (Some("Salt Winds"), vec!["Tom Ink".to_string()])
        );
        let info = blob_info(&conn, &open, 100).unwrap();
        assert_eq!(info.text.as_deref(), Some("gulls over the pier"));
    }

    #[test]
    fn sorts_by_each_key_with_missing_values_last() {
        let conn = index_with(&[
            ("/z/b.txt", "text/plain", None),
            ("/a/C.jpg", "image/jpeg", Some((0.0, 0.0))),
            ("/m/Ä.pdf", "application/pdf", None),
        ]);
        conn.execute_batch(
            "UPDATE blobs SET size = 30, first_seen = 3 WHERE mime = 'text/plain';
             UPDATE blobs SET size = 10, first_seen = 1 WHERE mime = 'image/jpeg';
             UPDATE blobs SET size = 20, first_seen = 2, mime = NULL WHERE mime = 'application/pdf';
             INSERT INTO media (hash, taken_at)
               SELECT hash, '2021-01-01T00:00:00' FROM blobs WHERE size = 30;",
        )
        .unwrap();
        let (b, c, a) = ("/z/b.txt", "/a/C.jpg", "/m/Ä.pdf");
        assert_eq!(ordered(&conn, SortKey::Name, false), [a, b, c]);
        assert_eq!(ordered(&conn, SortKey::Name, true), [c, b, a]);
        assert_eq!(ordered(&conn, SortKey::Size, true), [b, a, c]);
        assert_eq!(ordered(&conn, SortKey::Added, false), [c, a, b]);
        // Hits carry what `added` sorts by, for the web UI's Added column.
        let added = FindArgs {
            sort: SortKey::Added,
            ..Default::default()
        };
        let first_seen: Vec<i64> = search(&conn, &added)
            .unwrap()
            .0
            .iter()
            .map(|h| h.first_seen)
            .collect();
        assert_eq!(first_seen, [1, 2, 3]);
        assert_eq!(ordered(&conn, SortKey::Taken, false), [c, b, a]);
        assert_eq!(ordered(&conn, SortKey::Taken, true), [b, c, a]);
        assert_eq!(ordered(&conn, SortKey::Type, false), [c, b, a]);
        assert_eq!(ordered(&conn, SortKey::Type, true), [b, c, a]);
    }

    #[test]
    fn path_filter_is_a_literal_unicode_case_insensitive_substring() {
        let conn = index_with(&[
            ("/x/contains_x.txt", "text/plain", None),
            ("/x/containsAx.txt", "text/plain", None),
            ("/x/Ümlaut.txt", "text/plain", None),
            ("/x/100%.txt", "text/plain", None),
        ]);
        let by_path = |p: &str| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    path: Some(p.into()),
                    ..Default::default()
                }),
            )
        };
        assert_eq!(by_path("_x"), ["/x/contains_x.txt"]);
        assert_eq!(by_path("ümlaut"), ["/x/Ümlaut.txt"]);
        assert_eq!(by_path("0%."), ["/x/100%.txt"]);
        let by_mime = |m: &str| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    mime: Some(m.into()),
                    ..Default::default()
                }),
            )
        };
        assert_eq!(by_mime("text/").len(), 4);
        assert!(by_mime("text/%").is_empty());
    }

    fn glob(g: &str) -> Option<PathGlob> {
        Some(PathGlob::new(g).unwrap())
    }

    #[test]
    fn path_glob_matches_whole_paths_ignoring_case() {
        let conn = index_with(&[
            ("/home/sam/Pics/2019/Beach.JPG", "image/jpeg", None),
            (
                "/home/sam/pics/2019/notes/plan.pdf",
                "application/pdf",
                None,
            ),
            ("/home/sam/docs/2019-invoice.pdf", "application/pdf", None),
            ("/home/sam/docs/photo.jpg.txt", "text/plain", None),
            ("/home/sam/docs/Ümlaut.png", "image/png", None),
            ("/home/sam/docs/a*b.txt", "text/plain", None),
        ]);
        let (beach, plan, invoice, umlaut, star) = (
            "/home/sam/Pics/2019/Beach.JPG",
            "/home/sam/pics/2019/notes/plan.pdf",
            "/home/sam/docs/2019-invoice.pdf",
            "/home/sam/docs/Ümlaut.png",
            "/home/sam/docs/a*b.txt",
        );
        let by_glob = |g: &str| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    path_glob: glob(g),
                    ..Default::default()
                }),
            )
        };
        // `*` crosses `/`, and the whole path must match: not `photo.jpg.txt`.
        assert_eq!(by_glob("*.jpg"), [beach]);
        assert!(by_glob("beach.jpg").is_empty());
        assert!(by_glob("/home/sam/docs").is_empty());
        assert_eq!(by_glob("/home/sam/docs/**").len(), 4);
        assert_eq!(by_glob("*.{jpg,png}"), [beach, umlaut]);
        assert_eq!(by_glob("*/2019/*.pdf"), [plan]);
        assert_eq!(by_glob("*invoice*"), [invoice]);
        assert_eq!(by_glob("*/b?ach.jpg"), [beach]);
        assert_eq!(
            by_glob("/home/sam/docs/[!a-o]*.txt"),
            ["/home/sam/docs/photo.jpg.txt"]
        );
        assert_eq!(by_glob("*/a\\*b.txt"), [star]);
        // Case, also beyond ASCII, in the pattern and the path.
        assert_eq!(by_glob("/HOME/SAM/PICS/2019/*"), [beach, plan]);
        assert_eq!(by_glob("*/ümlaut.PNG"), [umlaut]);
        assert_eq!(by_glob("*/ÜMLAUT.png"), [umlaut]);
    }

    #[test]
    fn path_glob_classes_keep_their_ranges() {
        let m = |g: &str, p: &str| PathGlob::new(g).unwrap().is_match(p.as_bytes());
        // Valid as given, so valid: folded, these ranges would turn around.
        assert!(m("*/[A-_].txt", "/x/_.txt"));
        assert!(m("*/[A-_].txt", "/x/b.txt"));
        assert!(m("*/[Z-a].txt", "/x/^.txt"));
        assert!(PathGlob::new("[À-ß]").is_ok());
        assert!(PathGlob::new("*/Ü[İ-Ķ]").is_ok());
        // Nor widened: `[0-Z]` is not `[0-z]`, though it ignores case.
        assert!(!m("*/[0-Z].txt", "/x/_.txt"));
        assert!(m("*/[0-Z].txt", "/x/q.txt"));
        // Letters beyond ASCII still fold outside classes, escaped too,
        // and a POSIX class ends where its own `]` does.
        assert!(m("*/Ü[!x]*", "/x/über"));
        assert!(m("*/\\Übung", "/x/übung"));
        assert!(m("*/[[:digit:]]Ä", "/x/1ä"));
        assert_eq!(fold_beyond_ascii("[[:alpha:]É]É"), "[[:alpha:]É]é");
        assert_eq!(fold_beyond_ascii("[]Ä]Ä[!]Ö]Ö"), "[]Ä]ä[!]Ö]ö");
        assert_eq!(fold_beyond_ascii("A[Z-a]"), "A[Z-a]");
        // Folded alike, wherever a letter is: `to_lowercase` makes a final
        // `Σ` a `ς`, where a pattern's `Σ` would be a `σ`.
        assert!(m("*/ΟΔΟΣ", "/x/ΟΔΟΣ"));
        assert!(m("*/οδος", "/x/ΟΔΟΣ"));
        assert!(m("*/ΟΔΟΣ/*", "/x/οδος/a"));
        assert!(m("*/STRASSE.txt", "/x/Straße.txt"));
        // Errors speak of the pattern as given.
        let e = PathGlob::new("Ü{").unwrap_err().to_string();
        assert!(e.contains("'Ü{'"), "{e}");
    }

    #[test]
    fn path_glob_combines_with_the_other_filters() {
        let conn = index_with(&[
            ("/a/2019/x.pdf", "application/pdf", None),
            ("/a/2020/y.pdf", "application/pdf", None),
            ("/b/2019/z.jpg", "image/jpeg", None),
        ]);
        let find = |f: FilterArgs| found(&conn, FindArgs::from(f));
        let pdf = || glob("*.pdf");
        assert_eq!(
            find(FilterArgs {
                path_glob: pdf(),
                path: Some("2019".into()),
                ..Default::default()
            }),
            ["/a/2019/x.pdf"]
        );
        assert!(
            find(FilterArgs {
                path_glob: pdf(),
                mime: Some("image/".into()),
                ..Default::default()
            })
            .is_empty()
        );
        assert_eq!(
            find(FilterArgs {
                path_glob: glob("*/2019/*"),
                kind: Some("image".into()),
                ..Default::default()
            }),
            ["/b/2019/z.jpg"]
        );
        // As the Folders view counts content.
        let a = FindArgs::from(FilterArgs {
            path_glob: pdf(),
            ..Default::default()
        });
        assert_eq!(matching_hashes(&conn, &a).unwrap().len(), 2);
    }

    #[test]
    fn path_glob_matches_the_bytes_of_paths_that_are_not_utf8() {
        let conn = index_with(&[]);
        let raw: &[u8] = b"/x/caf\xe9.JPG";
        let hash = format!("{:064x}", 9);
        let a = Analysis {
            mime: Some("image/jpeg".into()),
            kind: crate::extract::kind_of(Some("image/jpeg")),
            media: None,
            text: None,
            phash: None,
            doc: None,
            audio: None,
        };
        db::put_blob(&conn, &hash, 1, &a, 1).unwrap();
        db::add_provenance(
            &conn,
            &db::Source {
                device: "d",
                path: &crate::source_path::text(raw),
                raw,
                hash: &hash,
                size: 1,
                mtime: None,
                mtime_ns: None,
                at: 1,
                seq: 1,
            },
        )
        .unwrap();
        let by_glob = |g: &str| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    path_glob: glob(g),
                    ..Default::default()
                }),
            )
        };
        // One byte, not its text `\xE9`.
        assert_eq!(by_glob("/x/caf?.jpg"), ["/x/caf\\xE9.JPG"]);
        assert_eq!(by_glob("*.jpg").len(), 1);
        assert!(by_glob("*xE9*").is_empty());
    }

    #[test]
    fn an_invalid_path_glob_is_an_error_with_globset_s_message() {
        let e = PathGlob::new("*.{jpg").unwrap_err().to_string();
        assert!(e.contains("*.{jpg") && e.contains("unclosed"), "{e}");
        // As a flag: refused before anything runs.
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            filter: FilterArgs,
        }
        let e = Cli::try_parse_from(["castle", "--path-glob", "[a"])
            .err()
            .expect("refused")
            .to_string();
        assert!(
            e.contains("--path-glob") && e.contains("unclosed character class"),
            "{e}"
        );
        let ok = Cli::try_parse_from(["castle", "--path-glob", "*.JPG"]).unwrap();
        assert_eq!(ok.filter.path_glob.unwrap().pattern(), "*.JPG");
    }

    #[test]
    fn a_limit_cuts_results_in_sql_and_says_so() {
        let conn = index_with(&[
            ("/a.txt", "text/plain", None),
            ("/b.txt", "text/plain", None),
            ("/c.txt", "text/plain", None),
        ]);
        let page = |limit: Option<usize>, hashes: bool| {
            let a = FindArgs {
                limit,
                hashes,
                sort: SortKey::Name,
                ..Default::default()
            };
            let (hits, more) = search(&conn, &a).unwrap();
            (hits.len(), more)
        };
        assert_eq!(page(Some(3), false), (3, false));
        assert_eq!(page(Some(2), false), (2, true));
        assert_eq!(page(Some(0), false), (0, true));
        assert_eq!(page(None, true), (3, false));
        assert!(
            !search_sql(&FindArgs {
                hashes: true,
                ..Default::default()
            })
            .0
            .contains("LIMIT")
        );

        // With --near, rows inside the bounding box but outside the circle
        // are dropped after SQL: no LIMIT there, or they would take the page.
        let conn = index_with(&[
            ("/1-corner.jpg", "image/jpeg", Some((0.8, 0.8))),
            ("/2-corner.jpg", "image/jpeg", Some((-0.8, -0.8))),
            ("/3-centre.jpg", "image/jpeg", Some((0.0, 0.0))),
        ]);
        let a = FindArgs {
            filter: FilterArgs {
                near: Some(LatLon {
                    lat: 0.0,
                    lon: 0.0,
                    place: None,
                }),
                radius: 100.0,
                ..Default::default()
            },
            limit: Some(1),
            sort: SortKey::Name,
            ..Default::default()
        };
        let (hits, more) = search(&conn, &a).unwrap();
        assert_eq!(hits[0].paths, ["/3-centre.jpg"]);
        assert!(!more);
    }

    #[test]
    fn near_works_across_the_antimeridian_and_at_the_poles() {
        let conn = index_with(&[
            ("/fiji.jpg", "image/jpeg", Some((0.0, -179.99))),
            ("/pole.jpg", "image/jpeg", Some((89.99, 120.0))),
            ("/far.jpg", "image/jpeg", Some((0.0, 170.0))),
        ]);
        let near = |lat, lon, radius| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    near: Some(LatLon {
                        lat,
                        lon,
                        place: None,
                    }),
                    radius,
                    ..Default::default()
                }),
            )
        };
        // ~2.2 km apart, on opposite sides of ±180°.
        assert_eq!(near(0.0, 179.99, 5.0), ["/fiji.jpg"]);
        // ~2.2 km from the pole photo, at a very different longitude.
        assert_eq!(near(89.99, -60.0, 5.0), ["/pole.jpg"]);
        assert!(near(0.0, 179.99, 1.0).is_empty());
        // Antipodes: exactly half the circumference away, no NaN.
        assert!(
            (haversine_km(0.0, 0.0, 0.0, 180.0) - EARTH_RADIUS_KM * std::f64::consts::PI).abs()
                < 1e-6
        );
        assert!(!haversine_km(10.0, 20.0, -10.0, -160.0).is_nan());
    }

    #[test]
    fn within_takes_a_box_that_may_cross_the_antimeridian() {
        let conn = index_with(&[
            ("/lisbon.jpg", "image/jpeg", Some((38.72, -9.14))),
            ("/fiji.jpg", "image/jpeg", Some((-17.7, 178.0))),
            ("/samoa.jpg", "image/jpeg", Some((-13.8, -172.1))),
            ("/nowhere.txt", "text/plain", None),
        ]);
        let within = |s: &str| {
            found(
                &conn,
                FindArgs::from(FilterArgs {
                    within: Some(parse_area(s).unwrap()),
                    ..Default::default()
                }),
            )
        };
        assert_eq!(within("30,-20,50,0"), ["/lisbon.jpg"]);
        assert_eq!(within("-20,170,-10,-170"), ["/fiji.jpg", "/samoa.jpg"]);
        assert_eq!(within("-20,170,-10,180"), ["/fiji.jpg"]);
        assert!(within("0,0,10,10").is_empty());
        let located = found(
            &conn,
            FindArgs::from(FilterArgs {
                located: true,
                ..Default::default()
            }),
        );
        assert_eq!(located.len(), 3, "{located:?}");
        for bad in [
            "1,2,3",
            "1,2,3,x",
            "10,0,0,10",
            "0,0,91,10",
            "0,-181,10,0",
            "nan,0,1,1",
        ] {
            assert!(parse_area(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn photos_without_a_longitude_never_match_near() {
        let conn = index_with(&[("/half.jpg", "image/jpeg", Some((89.99, 0.0)))]);
        conn.execute("UPDATE media SET lon = NULL", []).unwrap();
        let a = FindArgs::from(FilterArgs {
            near: Some(LatLon {
                lat: 89.99,
                lon: 0.0,
                place: None,
            }),
            radius: 50.0,
            ..Default::default()
        });
        assert!(found(&conn, a).is_empty());
        for a in [
            FindArgs::from(FilterArgs {
                within: Some(parse_area("89,-180,90,180").unwrap()),
                ..Default::default()
            }),
            FindArgs::from(FilterArgs {
                within: Some(parse_area("89,170,90,-170").unwrap()),
                ..Default::default()
            }),
            FindArgs::from(FilterArgs {
                located: true,
                ..Default::default()
            }),
        ] {
            assert!(found(&conn, a).is_empty());
        }
    }

    #[test]
    fn radius_and_limit_defaults() {
        assert!(parse_radius("-5").is_err());
        assert!(parse_radius("NaN").is_err());
        assert!(parse_radius("inf").is_err());
        assert_eq!(parse_radius("2.5"), Ok(2.5));
        assert_eq!(FindArgs::default().limit(), 50);
        let export = FindArgs {
            export: Some("out".into()),
            ..Default::default()
        };
        assert_eq!(export.limit(), usize::MAX);
    }

    #[test]
    fn bounding_box_contains_the_circle() {
        for (lat, lon, r) in [
            (0.0, 179.99, 5.0),
            (60.0, -179.9, 50.0),
            (-89.9, 0.0, 30.0),
            (45.0, 10.0, 0.0),
        ] {
            let b = bounding_box(lat, lon, r);
            // Points on the circle at many bearings are inside the box.
            for step in 0..360 {
                let (plat, plon) = destination(lat, lon, f64::from(step), r);
                assert!(
                    plat >= b.lat.0 && plat <= b.lat.1,
                    "lat {plat} for {lat},{lon},{r}"
                );
                if let Some(ranges) = &b.lon {
                    assert!(
                        ranges.iter().any(|(lo, hi)| plon >= *lo && plon <= *hi),
                        "lon {plon} for {lat},{lon},{r}"
                    );
                }
            }
        }
    }

    /// Point at `km` from (lat, lon) along `bearing` degrees.
    fn destination(lat: f64, lon: f64, bearing: f64, km: f64) -> (f64, f64) {
        let d = km / EARTH_RADIUS_KM;
        let (p1, l1, b) = (lat.to_radians(), lon.to_radians(), bearing.to_radians());
        let p2 = (p1.sin() * d.cos() + p1.cos() * d.sin() * b.cos()).asin();
        let l2 = l1 + (b.sin() * d.sin() * p1.cos()).atan2(d.cos() - p1.sin() * p2.sin());
        let lon2 = (l2.to_degrees() + 540.0).rem_euclid(360.0) - 180.0;
        (p2.to_degrees(), lon2)
    }

    #[test]
    fn distance() {
        // Lisbon → Porto ≈ 274 km
        let d = haversine_km(38.7223, -9.1393, 41.1579, -8.6291);
        assert!((d - 274.0).abs() < 5.0, "{d}");
    }

    #[test]
    fn near_takes_coordinates_or_a_place() {
        let at = parse_near("38.72,-9.14").unwrap();
        assert_eq!((at.lat, at.lon), (38.72, -9.14));
        assert!(at.place.is_none());
        assert_eq!(parse_near("91,0").unwrap_err(), "coordinates out of range");
        assert!(parse_near("nope").is_err());
        // Mistyped coordinates get coordinate errors.
        assert_eq!(parse_near("38.72,-9.14x").unwrap_err(), "invalid longitude");
        assert_eq!(
            parse_near("38.72, -9.14, 5").unwrap_err(),
            "invalid longitude"
        );
        assert_eq!(parse_near("38.72").unwrap_err(), "expected LAT,LON");
        assert_eq!(parse_near("38.72,").unwrap_err(), "invalid longitude");
        // `nan` and `inf` are not numbers here.
        assert_eq!(parse_near("Nan, Nan").unwrap().place.unwrap().country, "TH");
        assert!(
            parse_near("inf,0")
                .unwrap_err()
                .starts_with("unknown place")
        );
        assert_eq!(parse_near("0,inf").unwrap_err(), "invalid longitude");
        // Places are looked up only when it isn't two numbers.
        let at = parse_near("Lisbon").unwrap();
        assert!((at.lat - 38.72).abs() < 0.1 && (at.lon + 9.14).abs() < 0.1);
        assert_eq!(at.place.unwrap().country, "PT");
    }

    /// The query plan of a search.
    fn plan(conn: &Connection, a: &FindArgs) -> String {
        let (sql, args) = search_sql(a);
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        stmt.query_map(params_from_iter(args), |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn output_for_pipes_has_every_match() {
        let pipe = |paths: bool, hashes: bool| FindArgs {
            paths,
            hashes,
            ..Default::default()
        };
        assert_eq!(pipe(false, false).limit(), 50);
        assert_eq!(pipe(true, false).limit(), usize::MAX);
        assert_eq!(pipe(false, true).limit(), usize::MAX);
        let limited = FindArgs {
            hashes: true,
            limit: Some(3),
            ..Default::default()
        };
        assert_eq!(limited.limit(), 3);
    }

    #[test]
    fn date_and_place_searches_use_indexes() {
        let conn = index_with(&[]);
        let by_date = FindArgs::from(FilterArgs {
            after: Some("2019".into()),
            before: Some("2020".into()),
            ..Default::default()
        });
        let near = FindArgs::from(FilterArgs {
            near: Some(parse_near("38.72,-9.14").unwrap()),
            ..Default::default()
        });
        let within = FindArgs::from(FilterArgs {
            within: Some(parse_area("30,-20,50,0").unwrap()),
            ..Default::default()
        });
        let across_180 = FindArgs::from(FilterArgs {
            within: Some(parse_area("-20,170,-10,-170").unwrap()),
            ..Default::default()
        });
        for (a, indexes) in [
            (&by_date, ["media_taken", "corrections_taken"]),
            (&near, ["media_geo", "corrections_geo"]),
            (&within, ["media_geo", "corrections_geo"]),
            (&across_180, ["media_geo", "corrections_geo"]),
        ] {
            let p = plan(&conn, a);
            for index in indexes {
                assert!(p.contains(index), "{index}: {p}");
            }
            assert!(!p.contains("SCAN b"), "no scan of all blobs: {p}");
        }
    }

    /// An index of files with these capture times as the files say
    /// (`media`), and these corrections, located at (0, 0).
    fn index_taken(found: &[Option<&str>], corrected: &[(usize, &str)]) -> Connection {
        let files: Vec<(String, Option<(f64, f64)>)> = (0..found.len())
            .map(|i| (format!("/f/{i}.jpg"), Some((0.0, 0.0))))
            .collect();
        let fixtures: Vec<Fixture> = files
            .iter()
            .map(|(p, g)| (p.as_str(), "image/jpeg", *g))
            .collect();
        let conn = index_with(&fixtures);
        for (i, t) in found.iter().enumerate() {
            let hash = format!("{:064x}", i + 1);
            conn.execute(
                "UPDATE media SET taken_at = ?2 WHERE hash = ?1",
                params![hash, t],
            )
            .unwrap();
        }
        for (i, t) in corrected {
            let hash = format!("{:064x}", i + 1);
            conn.execute(
                "INSERT INTO corrections (hash, taken_at) VALUES (?1, ?2)",
                params![hash, t],
            )
            .unwrap();
        }
        conn
    }

    fn buckets(t: &Timeline) -> Vec<(&str, u64)> {
        t.buckets
            .iter()
            .map(|b| (b.period.as_str(), b.count))
            .collect()
    }

    #[test]
    fn timeline_counts_by_local_time_as_after_and_before_do() {
        let conn = index_taken(
            &[
                // The last moment of a year, and the first of the next: by
                // their own digits, whatever their offset says in UTC.
                Some("2019-12-31T23:59:59"),
                Some("2019-12-31T23:30:00-05:00"),
                Some("2020-01-01T00:00:00"),
                Some("2020-01-01T00:30:00+14:00"),
                Some("2020-02-29T12:00:00Z"),
                // No date, as the file says, unless corrected.
                None,
                None,
                // A file's date, corrected to just a year.
                Some("2018-05-01T10:00:00"),
            ],
            &[(6, "2021-03-04T05:06:07"), (7, "2019")],
        );
        let all = FindArgs::default();
        let years = timeline(&conn, &all, Unit::Year).unwrap();
        assert_eq!(buckets(&years), [("2019", 3), ("2020", 3), ("2021", 1)]);
        assert_eq!((years.undated, years.imprecise), (1, 0));

        let months = timeline(&conn, &all, Unit::Month).unwrap();
        assert_eq!(
            buckets(&months),
            [
                ("2019-12", 2),
                ("2020-01", 2),
                ("2020-02", 1),
                ("2021-03", 1)
            ]
        );
        // Corrected to 2019: not a month of it.
        assert_eq!((months.undated, months.imprecise), (1, 1));

        // A period's bars add up to what --after and --before find.
        let in_2020 = FindArgs::from(FilterArgs {
            after: Some("2020".into()),
            before: Some("2021".into()),
            ..Default::default()
        });
        let days = timeline(&conn, &in_2020, Unit::Day).unwrap();
        assert_eq!(buckets(&days), [("2020-01-01", 2), ("2020-02-29", 1)]);
        assert_eq!((days.undated, days.imprecise), (0, 0));
        assert_eq!(found(&conn, in_2020).len(), 3);
        let december = FindArgs::from(FilterArgs {
            after: Some("2019-12".into()),
            before: Some("2020-01".into()),
            ..Default::default()
        });
        let days = timeline(&conn, &december, Unit::Day).unwrap();
        assert_eq!(buckets(&days), [("2019-12-31", 2)]);
        // Corrected to 2019: it overlaps December 2019, so a search finds it.
        assert_eq!(days.imprecise, 1);
        assert_eq!(found(&conn, december).len(), 3);
    }

    #[test]
    fn timeline_unit_from_the_range_and_the_results() {
        let unit = |taken: &[&str], corrected: &[(usize, &str)], after: &str, before: &str| {
            let found: Vec<Option<&str>> = taken.iter().map(|t| Some(*t)).collect();
            let conn = index_taken(&found, corrected);
            let given = |s: &str| (!s.is_empty()).then(|| s.to_string());
            let a = FilterArgs {
                after: given(after),
                before: given(before),
                ..Default::default()
            };
            timeline_auto(&conn, &a).unwrap().unit
        };
        let (year, month, day) = (Unit::Year, Unit::Month, Unit::Day);
        // No date filter: the span of the results' dates.
        assert_eq!(unit(&[], &[], "", ""), year);
        // One day, however many files: months of its year, not days.
        assert_eq!(unit(&["2019-05-28T10:00:00"], &[], "", ""), month);
        let one_day = ["2019-05-28T08:00:00", "2019-05-28T23:59:59+02:00"];
        assert_eq!(unit(&one_day, &[], "", ""), month);
        // Within a month, and within two: days.
        assert_eq!(
            unit(&["2019-05-02T10:00:00", "2019-05-28"], &[], "", ""),
            day
        );
        assert_eq!(
            unit(&["2019-05-01", "2019-07-01T12:00:00"], &[], "", ""),
            day
        );
        assert_eq!(unit(&["2019-05-01", "2019-07-03"], &[], "", ""), month);
        // Within a year, and within three: months.
        assert_eq!(unit(&["2019-01-05", "2019-11-30"], &[], "", ""), month);
        assert_eq!(
            unit(&["2017-01-01", "2019-12-31T23:00:00"], &[], "", ""),
            month
        );
        // Many years: years.
        assert_eq!(unit(&["2010-06-01", "2019-12-31"], &[], "", ""), year);
        assert_eq!(unit(&["2016-11-30", "2020-01-02"], &[], "", ""), year);
        // Dated only to a year or a month: the span is that of the files
        // with a day, the others are counted apart.
        let mixed = ["2019-05-27", "2019-05-28", "2019-01-01"];
        assert_eq!(unit(&mixed, &[(2, "2019-05")], "", ""), day);
        assert_eq!(unit(&mixed, &[(2, "2019")], "", ""), day);
        assert_eq!(unit(&mixed, &[(2, "2010")], "", ""), day);
        assert_eq!(unit(&["2019-05-28"], &[(0, "2019")], "", ""), year);
        // Without a day: months only.
        let months = ["2019-01-01", "2019-01-01", "2019-01-01"];
        assert_eq!(
            unit(
                &months,
                &[(0, "2019-05"), (1, "2019-05"), (2, "2019-05")],
                "",
                ""
            ),
            month
        );
        assert_eq!(
            unit(
                &months,
                &[(0, "2019-05"), (1, "2019-06"), (2, "2019")],
                "",
                ""
            ),
            month
        );
        assert_eq!(
            unit(
                &months,
                &[(0, "2017-01"), (1, "2019-12"), (2, "2018")],
                "",
                ""
            ),
            month
        );
        assert_eq!(
            unit(
                &months,
                &[(0, "2016-12"), (1, "2020-01"), (2, "2018")],
                "",
                ""
            ),
            year
        );

        // A date filter wider than the results: as without one.
        let may = ["2019-05-02T10:00:00", "2019-05-28"];
        assert_eq!(unit(&may, &[], "2000", "2030"), day);
        assert_eq!(unit(&may, &[], "2019", ""), day);
        assert_eq!(unit(&["2019-05-28"], &[], "2010", "2020"), month);
        // A narrower one keeps its own unit.
        assert_eq!(unit(&["2019-05-28"], &[], "2019-05", "2019-06"), day);
        assert_eq!(unit(&["2019-05-28"], &[], "2019", "2020"), month);
        assert_eq!(
            unit(&["2015-01-01", "2019-05-28"], &[], "2018", "2020"),
            month
        );
        assert_eq!(unit(&[], &[], "2019-05", "2019-06"), day);
        // Not periods, or an empty range: as no filter.
        assert_eq!(unit(&["2019-05-28"], &[], "2019", "2020-13"), month);
        assert_eq!(unit(&[], &[], "2020", "2019"), year);
    }

    #[test]
    fn days_of_periods() {
        assert_eq!(period_day("1970"), Some(0));
        assert_eq!(period_day("1970-01-02"), Some(1));
        assert_eq!(period_day("2000-03-01"), Some(11_017));
        assert_eq!(period_day("0000-01-01"), Some(-719_528));
        assert_eq!(range_days(Some("2020-02"), Some("2020-03")), Some(29));
        assert_eq!(range_days(Some("2019-02"), Some("2019-03")), Some(28));
        for bad in [
            "",
            "19",
            "2019-2",
            "2019-02-29",
            "2019-00",
            "2019-06-14T10:00",
            "x019",
        ] {
            assert_eq!(period_day(bad), None, "{bad}");
        }
    }

    #[test]
    fn timeline_counts_what_search_finds_whatever_its_limit() {
        let conn = index_with(&[
            ("/a/near.jpg", "image/jpeg", Some((38.72, -9.14))),
            // In the bounding box of 5 km around it, but farther.
            ("/a/corner.jpg", "image/jpeg", Some((38.76, -9.09))),
            ("/a/far.jpg", "image/jpeg", Some((48.85, 2.35))),
            ("/a/notes.txt", "text/plain", None),
        ]);
        let near = || {
            FindArgs::from(FilterArgs {
                near: Some(parse_near("38.72,-9.14").unwrap()),
                radius: 5.0,
                ..Default::default()
            })
        };
        assert_eq!(found(&conn, near()), ["/a/near.jpg"]);
        let t = timeline(&conn, &near(), Unit::Year).unwrap();
        assert_eq!(buckets(&t), [("2020", 1)]);

        let all = FindArgs {
            limit: Some(1),
            ..Default::default()
        };
        let t = timeline(&conn, &all, Unit::Year).unwrap();
        assert_eq!(buckets(&t), [("2020", 3)]);
        assert_eq!(t.undated, 1);
        let images = FindArgs::from(FilterArgs {
            kind: Some("image".into()),
            ..Default::default()
        });
        assert_eq!(timeline(&conn, &images, Unit::Year).unwrap().undated, 0);
    }

    #[test]
    fn timeline_takes_the_map_filters_and_corrected_places() {
        let conn = index_with(&[
            ("/a/lisbon.jpg", "image/jpeg", Some((38.72, -9.14))),
            ("/a/paris.jpg", "image/jpeg", Some((48.85, 2.35))),
            // Taken in Paris, as the file says, but corrected to Lisbon.
            ("/a/moved.jpg", "image/jpeg", Some((48.85, 2.35))),
            ("/a/notes.txt", "text/plain", None),
        ]);
        conn.execute(
            "INSERT INTO corrections (hash, taken_at, lat, lon) VALUES (?1, '2019-06', 38.72, -9.14)",
            [format!("{:064x}", 3)],
        )
        .unwrap();
        let count = |a: FindArgs, unit| {
            let t = timeline(&conn, &a, unit).unwrap();
            (
                buckets(&t)
                    .into_iter()
                    .map(|(p, n)| (p.to_string(), n))
                    .collect::<Vec<_>>(),
                t.undated,
                t.imprecise,
            )
        };
        let periods = |ps: &[(&str, u64)]| -> Vec<(String, u64)> {
            ps.iter().map(|(p, n)| (p.to_string(), *n)).collect()
        };

        // The map counts only files with a location.
        let located = FindArgs::from(FilterArgs {
            located: true,
            ..Default::default()
        });
        assert_eq!(
            count(located, Unit::Year),
            (periods(&[("2019", 1), ("2020", 2)]), 0, 0)
        );
        // A box around Lisbon: the corrected place counts, the file's does not.
        let within = FindArgs::from(FilterArgs {
            within: Some(parse_area("38,-10,39,-9").unwrap()),
            ..Default::default()
        });
        assert_eq!(
            count(within, Unit::Year),
            (periods(&[("2019", 1), ("2020", 1)]), 0, 0)
        );
        let near = FindArgs::from(FilterArgs {
            near: Some(parse_near("38.72,-9.14").unwrap()),
            ..Default::default()
        });
        assert_eq!(count(near, Unit::Year).0.len(), 2);
        let near_paris = FindArgs::from(FilterArgs {
            near: Some(parse_near("48.85,2.35").unwrap()),
            ..Default::default()
        });
        assert_eq!(
            count(near_paris, Unit::Year),
            (periods(&[("2020", 1)]), 0, 0)
        );

        // Corrected to a month: one of the months, but no day of it.
        let june = || {
            FindArgs::from(FilterArgs {
                after: Some("2019-06".into()),
                before: Some("2019-07".into()),
                ..Default::default()
            })
        };
        assert_eq!(
            count(june(), Unit::Month),
            (periods(&[("2019-06", 1)]), 0, 0)
        );
        assert_eq!(count(june(), Unit::Day), (vec![], 0, 1));
        assert_eq!(found(&conn, june()), ["/a/moved.jpg"]);
    }

    #[test]
    fn similar_photos_in_order() {
        let conn = db::memory().unwrap();
        // (name, size, phash): two groups, linked through `c` only, and one
        // alone. High bits set, so they are stored as negative integers.
        let base = 0xf0f0_0000_ffff_0000_u64;
        let photos = [
            ("a", 100, base),
            ("b", 300, base ^ 0b11),
            ("c", 200, base ^ 0b11 << 62),
            ("d", 50, base ^ 0b11 << 62 ^ 0b1111 << 20),
            ("x", 10, 0x1234_5678_9abc_def0),
            ("y", 20, 0x1234_5678_9abc_def0 ^ 1),
            ("z", 30, !base),
        ];
        let hash_of = |name: &str| name.repeat(64);
        for (name, size, p) in photos {
            let a = Analysis {
                mime: Some("image/jpeg".into()),
                kind: "image",
                media: None,
                text: None,
                phash: Some(p),
                doc: None,
                audio: None,
            };
            let hash = hash_of(name);
            db::put_blob(&conn, &hash, size, &a, 1).unwrap();
            db::add_provenance(
                &conn,
                &db::Source {
                    device: "d",
                    path: &format!("/p/{name}.jpg"),
                    raw: format!("/p/{name}.jpg").as_bytes(),
                    hash: &hash,
                    size,
                    mtime: None,
                    mtime_ns: None,
                    at: 1,
                    seq: 1,
                },
            )
            .unwrap();
        }
        let names = |photos: &[SimilarPhoto]| -> Vec<(char, u32)> {
            photos
                .iter()
                .map(|p| (p.hash.chars().next().unwrap(), p.distance))
                .collect()
        };

        conn.execute(
            "INSERT INTO provenance(device,path,raw,hash,size,first_at,last_at,last_seq)
             VALUES ('other','/copy.jpg',CAST('/copy.jpg' AS BLOB),?,300,1,1,1)",
            [hash_of("b")],
        )
        .unwrap();

        for name in ["b", "c"] {
            conn.execute(
                "INSERT INTO media (hash, taken_at, lat, lon) VALUES (?, '2021-08-04', 45, 10)",
                [hash_of(name)],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO corrections (hash, taken_at, lat, lon) VALUES (?, '2020-06', 0, 0)",
            [hash_of("b")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tags (hash, tag, tag_key) VALUES (?, 'Hike', 'hike')",
            [hash_of("b")],
        )
        .unwrap();

        // Both dups and show report the same effective metadata for b and c.
        let check_metadata = |photos: &[SimilarPhoto]| {
            let [b, c, ..] = photos else {
                panic!("expected two matches")
            };
            assert_eq!(b.taken_at.as_deref(), Some("2020-06"));
            assert!(b.has_location);
            assert_eq!(b.tags, ["Hike"]);
            assert_eq!(b.path_count, 2);
            assert_eq!(c.taken_at.as_deref(), Some("2021-08-04"));
            assert!(c.has_location);
            assert!(c.tags.is_empty());
            assert_eq!(c.path_count, 1);
        };

        // Largest group first, largest photo first, distances from it (`d`
        // is in by way of `c`, though further from `b` than the threshold).
        let groups = similar_of(&conn, 4, 10).unwrap();
        let got: Vec<_> = groups.iter().map(|g| names(g)).collect();
        assert_eq!(
            got,
            [
                vec![('b', 0), ('c', 4), ('a', 2), ('d', 8)],
                vec![('y', 0), ('x', 1)]
            ]
        );
        check_metadata(&groups[0]);
        assert_eq!(groups[0][0].sources.len(), 2);
        assert_eq!(groups[0][0].sources[0].path, "/p/b.jpg");
        assert_eq!(similar_of(&conn, 4, 1).unwrap().len(), 1);

        let grouped = PhotoGroups::new(phashes(&conn).unwrap(), 4);
        let page = grouped.page(&conn, 0, 1, 2, 1).unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].total, 4);
        assert_eq!(names(&page.groups[0].photos), got[0][..2]);
        assert_eq!(page.groups[0].photos[0].sources.len(), 1);
        assert_eq!(page.groups[0].photos[0].sources[0].path, "/p/b.jpg");
        let next = grouped.page(&conn, 1, 1, 2, 1).unwrap();
        assert_eq!(names(&next.groups[0].photos), got[1]);

        // Closest first, then largest; never the photo itself.
        let close = similar_to(&conn, &hash_of("a"), 4, 10).unwrap();
        assert_eq!(names(&close), [('b', 2), ('c', 2)]);
        check_metadata(&close);
        assert_eq!(close[0].sources.len(), 2);
        assert_eq!(close[0].mime.as_deref(), Some("image/jpeg"));
        assert_eq!(
            names(&similar_to(&conn, &hash_of("a"), 4, 1).unwrap()),
            [('b', 2)]
        );
        assert!(similar_to(&conn, &hash_of("z"), 4, 10).unwrap().is_empty());
        assert!(
            similar_to(&conn, &"0".repeat(64), 4, 10)
                .unwrap()
                .is_empty()
        );

        // Removing the bridge c disconnects d, and x leaves y alone.
        conn.execute(
            "DELETE FROM blobs WHERE hash IN (?,?)",
            [hash_of("c"), hash_of("x")],
        )
        .unwrap();
        let current = phashes(&conn).unwrap();
        assert!(!grouped.matches(&current, 4));
        let page = PhotoGroups::new(current, 4)
            .page(&conn, 0, 25, 40, 1)
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(names(&page.groups[0].photos), [('b', 0), ('a', 2)]);
    }

    #[test]
    fn bytes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(-2048), "-2.0 KiB");
    }

    #[test]
    fn paths_not_in_utf8_carry_their_bytes() {
        // A byte that is not UTF-8, and a name that spells its escape: the
        // same text, told apart only by the hex.
        let conn = index_with(&[("/a/plain.txt", "text/plain", None)]);
        let hash = format!("{:064x}", 1);
        let odd = b"/a/caf\xe9.txt";
        let text = crate::source_path::text(odd);
        assert_eq!(text, "/a/caf\\xE9.txt");
        // The look-alike first, so that the order of rows alone would put
        // it first too.
        for (i, (device, raw)) in [("e", text.as_bytes()), ("d", &odd[..])]
            .into_iter()
            .enumerate()
        {
            db::add_provenance(
                &conn,
                &db::Source {
                    device,
                    path: &text,
                    raw,
                    hash: &hash,
                    size: 1,
                    mtime: None,
                    mtime_ns: None,
                    at: 1,
                    seq: 10 + i as u64,
                },
            )
            .unwrap();
        }

        let (hits, _) = search(&conn, &FindArgs::default()).unwrap();
        let hit = serde_json::to_value(&hits[0]).unwrap();
        assert_eq!(
            hit["paths"],
            serde_json::json!(["/a/caf\\xE9.txt", "/a/caf\\xE9.txt", "/a/plain.txt"])
        );
        let hex = hit["paths_hex"].as_array().unwrap();
        assert_eq!(hex.len(), 3);
        // Equal texts in the order of their bytes: `\\` (0x5c) before 0xe9.
        assert_eq!(
            hex,
            &[
                serde_json::Value::Null,
                serde_json::json!("2f612f636166e92e747874"),
                serde_json::Value::Null,
            ]
        );

        let sources = serde_json::to_value(blob_info(&conn, &hash, 0).unwrap().sources).unwrap();
        assert_eq!(
            sources,
            serde_json::json!([
                {"device": "d", "path": "/a/caf\\xE9.txt", "path_hex": "2f612f636166e92e747874"},
                {"device": "d", "path": "/a/plain.txt"},
                {"device": "e", "path": "/a/caf\\xE9.txt"},
            ])
        );
        let dups = serde_json::to_value(dups_of(&conn, 10).unwrap()).unwrap();
        assert_eq!(dups[0]["sources"][0]["path_hex"], "2f612f636166e92e747874");
        assert!(dups[0]["sources"][1].get("path_hex").is_none());

        // Paths that are all UTF-8 have no `paths_hex`.
        let plain = index_with(&[("/a/plain.txt", "text/plain", None)]);
        let (hits, _) = search(&plain, &FindArgs::default()).unwrap();
        assert!(
            serde_json::to_value(&hits[0])
                .unwrap()
                .get("paths_hex")
                .is_none()
        );
    }

    #[test]
    fn names_not_in_utf8_carry_their_bytes() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("query-name-hex");
        let opts = crate::ingest::tests::opts();
        crate::ingest::run(&store, &mut conn, &[dir.join("src/b/other.txt")], &opts).unwrap();
        let hash = search(&conn, &FindArgs::default()).unwrap().0[0]
            .hash
            .clone();
        let reply = serde_json::to_value(blob_reply(&store, &conn, &hash).unwrap()).unwrap();
        assert_eq!(reply["name"], "other.txt");
        assert!(reply.get("name_hex").is_none());

        // The latest source names the export: one that is not UTF-8.
        let raw = b"/a/caf\xe9.txt";
        let text = crate::source_path::text(raw);
        db::add_provenance(
            &conn,
            &db::Source {
                device: "d",
                path: &text,
                raw,
                hash: &hash,
                size: 1,
                mtime: None,
                mtime_ns: None,
                at: i64::MAX,
                seq: u64::MAX >> 1,
            },
        )
        .unwrap();
        let reply = serde_json::to_value(blob_reply(&store, &conn, &hash).unwrap()).unwrap();
        assert_eq!(reply["name"], "caf\\xE9.txt");
        assert_eq!(reply["name_hex"], "636166e92e747874");
    }
}
