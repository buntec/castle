use anyhow::Result;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::db;
use crate::store::Store;

#[derive(Clone, Copy, Debug)]
pub struct LatLon {
    lat: f64,
    lon: f64,
}

fn parse_latlon(s: &str) -> Result<LatLon, String> {
    let (a, b) = s.split_once(',').ok_or("expected LAT,LON")?;
    let lat: f64 = a.trim().parse().map_err(|_| "invalid latitude")?;
    let lon: f64 = b.trim().parse().map_err(|_| "invalid longitude")?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("coordinates out of range".into());
    }
    Ok(LatLon { lat, lon })
}

#[derive(clap::Args)]
pub struct FindArgs {
    /// Full-text query over text content (SQLite FTS5 syntax: `invoice AND 2021`, `"exact phrase"`)
    pub text: Option<String>,
    /// Substring of a path the content was ingested from (case-insensitive)
    #[arg(long)]
    pub path: Option<String>,
    /// MIME type prefix, e.g. `image/`, `application/pdf`
    #[arg(long)]
    pub mime: Option<String>,
    /// Kind of content
    #[arg(long, value_parser = ["image", "video", "audio", "document", "text", "archive", "other"])]
    pub kind: Option<String>,
    /// Captured at or after this ISO prefix: 2019, 2019-06, 2019-06-01
    #[arg(long)]
    pub after: Option<String>,
    /// Captured before this ISO prefix (exclusive)
    #[arg(long)]
    pub before: Option<String>,
    /// Captured near LAT,LON (decimal degrees)
    #[arg(long, value_parser = parse_latlon, allow_hyphen_values = true)]
    pub near: Option<LatLon>,
    /// Radius for --near, in km
    #[arg(long, default_value_t = 5.0)]
    pub radius: f64,
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// Print the stored file of each result and nothing else (for piping)
    #[arg(long, conflicts_with = "export")]
    pub paths: bool,
    /// Export the results into this directory under their original names
    #[arg(long, value_name = "DIR")]
    pub export: Option<std::path::PathBuf>,
}

struct Hit {
    hash: String,
    mime: Option<String>,
    taken_at: Option<String>,
}

pub fn find(store: &Store, conn: &Connection, a: &FindArgs) -> Result<()> {
    let mut sql = String::from(
        "SELECT b.hash, b.mime, m.taken_at, m.lat, m.lon
         FROM blobs b LEFT JOIN media m ON m.hash = b.hash WHERE 1",
    );
    let mut args: Vec<Value> = Vec::new();
    let mut push = |clause: &str, v: String| {
        sql.push_str(clause);
        args.push(Value::Text(v));
    };

    if let Some(q) = &a.text {
        push(
            " AND b.id IN (SELECT rowid FROM text_fts WHERE text_fts MATCH ?)",
            q.clone(),
        );
    }
    if let Some(p) = &a.path {
        push(
            " AND EXISTS (SELECT 1 FROM provenance p WHERE p.hash = b.hash AND p.path LIKE ?)",
            format!("%{p}%"),
        );
    }
    if let Some(m) = &a.mime {
        push(" AND b.mime LIKE ?", format!("{m}%"));
    }
    if let Some(k) = &a.kind {
        push(" AND b.kind = ?", k.clone());
    }
    if let Some(t) = &a.after {
        push(" AND m.taken_at >= ?", t.clone());
    }
    if let Some(t) = &a.before {
        push(" AND m.taken_at < ?", t.clone());
    }
    if let Some(c) = a.near {
        // Coarse bounding box in SQL, exact distance below.
        let dlat = a.radius / 111.0;
        let dlon = a.radius / (111.0 * c.lat.to_radians().cos().max(0.01));
        sql.push_str(" AND m.lat BETWEEN ? AND ? AND m.lon BETWEEN ? AND ?");
        args.extend([c.lat - dlat, c.lat + dlat, c.lon - dlon, c.lon + dlon].map(Value::Real));
    }
    sql.push_str(" ORDER BY m.taken_at IS NULL, m.taken_at, b.hash");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok((
            Hit {
                hash: r.get(0)?,
                mime: r.get(1)?,
                taken_at: r.get(2)?,
            },
            r.get::<_, Option<f64>>(3)?,
            r.get::<_, Option<f64>>(4)?,
        ))
    })?;

    let mut paths_stmt =
        conn.prepare("SELECT path FROM provenance WHERE hash = ?1 ORDER BY path")?;
    let mut shown = 0;
    let mut truncated = false;
    let mut to_export = Vec::new();
    for row in rows {
        let (hit, lat, lon) = row?;
        if let (Some(c), Some(lat), Some(lon)) = (a.near, lat, lon)
            && haversine_km(c.lat, c.lon, lat, lon) > a.radius
        {
            continue;
        }
        let paths: Vec<String> = paths_stmt
            .query_map([&hit.hash], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let first = paths.first().map(String::as_str).unwrap_or("");

        if shown >= a.limit {
            truncated = true;
            break;
        }
        if a.export.is_some() {
            to_export.push(hit.hash.clone());
        } else if a.paths {
            println!("{}", store.blob_path(&hit.hash).display());
        } else {
            let more = match paths.len() {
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
        shown += 1;
    }
    if shown == 0 && !a.paths {
        eprintln!("no matches");
    }
    if truncated {
        eprintln!(
            "note: showing the first {} matches; use --limit for more",
            a.limit
        );
    }
    if let Some(dir) = &a.export {
        let exported = crate::export::export_hashes(store, conn, &to_export, dir)?;
        eprintln!("exported {} files to {}", exported.len(), dir.display());
    }
    Ok(())
}

pub fn show(store: &Store, conn: &Connection, prefix: &str) -> Result<()> {
    let hash = db::resolve(conn, prefix)?;
    let (size, mime, first_seen): (i64, Option<String>, i64) = conn.query_row(
        "SELECT size, mime, first_seen FROM blobs WHERE hash = ?1",
        [&hash],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;

    println!("hash        {hash}");
    println!("stored at   {}", store.blob_path(&hash).display());
    println!("size        {} ({size} bytes)", human_bytes(size));
    println!("mime        {}", mime.as_deref().unwrap_or("-"));
    println!("ingested    {first_seen} (unix)");

    let media = conn
        .query_row(
            "SELECT taken_at, lat, lon, make, model, taken_source FROM media WHERE hash = ?1",
            [&hash],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<f64>>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((taken, lat, lon, make, model, source)) = media {
        let source = source.map(|s| format!(" (from {s})")).unwrap_or_default();
        println!("taken at    {}{source}", taken.as_deref().unwrap_or("-"));
        if let (Some(lat), Some(lon)) = (lat, lon) {
            println!("location    {lat:.6},{lon:.6}");
        }
        let camera = [make, model]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if !camera.is_empty() {
            println!("camera      {camera}");
        }
    }

    println!("ingested from:");
    let mut stmt =
        conn.prepare("SELECT device, path FROM provenance WHERE hash = ?1 ORDER BY device, path")?;
    for row in stmt.query_map([&hash], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (device, path) = row?;
        println!("  {device}:{path}");
    }

    let body: Option<String> = conn
        .query_row(
            "SELECT body FROM text_fts WHERE rowid = (SELECT id FROM blobs WHERE hash = ?1)",
            [&hash],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(body) = body {
        let preview: String = body.chars().take(300).collect();
        println!(
            "text:\n{preview}{}",
            if body.chars().count() > 300 {
                "…"
            } else {
                ""
            }
        );
    }
    Ok(())
}

pub fn stats(conn: &Connection) -> Result<()> {
    let one = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };

    let files = one("SELECT count(*) FROM provenance")?;
    let disk = one("SELECT coalesce(sum(size), 0) FROM provenance")?;
    let blobs = one("SELECT count(*) FROM blobs")?;
    let unique = one("SELECT coalesce(sum(size), 0) FROM blobs")?;
    let images = one("SELECT count(*) FROM blobs WHERE kind = 'image'")?;
    let taken = one("SELECT count(*) FROM media WHERE taken_at IS NOT NULL")?;
    let from_name = one("SELECT count(*) FROM media WHERE taken_source = 'filename'")?;
    let gps = one("SELECT count(*) FROM media WHERE lat IS NOT NULL")?;
    let with_text = |kind: &str| -> rusqlite::Result<i64> {
        conn.query_row(
            "SELECT count(*) FROM blobs b JOIN text_fts t ON t.rowid = b.id WHERE b.kind = ?1",
            [kind],
            |r| r.get(0),
        )
    };
    let docs = one("SELECT count(*) FROM blobs WHERE kind = 'document'")?;
    let docs_text = with_text("document")?;
    let texts = one("SELECT count(*) FROM blobs WHERE kind = 'text'")?;
    let texts_indexed = with_text("text")?;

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
    let mut stmt =
        conn.prepare("SELECT kind, count(*), sum(size) FROM blobs GROUP BY 1 ORDER BY 3 DESC")?;
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })? {
        let (kind, n, bytes) = row?;
        println!("  {kind:<12}  {n:>10}  {:>10}", human_bytes(bytes));
    }

    println!("\nimages          {images:>10}");
    println!("  with time     {taken:>10}  ({from_name} from filename)");
    println!("  with GPS      {gps:>10}");
    println!("documents       {docs:>10}");
    println!("  with text     {docs_text:>10}");
    println!("text files      {texts:>10}");
    println!("  indexed       {texts_indexed:>10}");

    println!("\ntop types by size:");
    let mut stmt = conn.prepare(
        "SELECT coalesce(mime, 'unknown'), count(*), sum(size) FROM blobs
         GROUP BY 1 ORDER BY 3 DESC LIMIT 12",
    )?;
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })? {
        let (mime, n, bytes) = row?;
        println!("  {mime:<32} {n:>8}  {:>10}", human_bytes(bytes));
    }
    Ok(())
}

pub fn dups(conn: &Connection, limit: usize) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.size, count(*) AS n FROM provenance p JOIN blobs b USING (hash)
         GROUP BY b.hash HAVING n > 1 ORDER BY (n - 1) * b.size DESC LIMIT ?1",
    )?;
    let mut paths_stmt =
        conn.prepare("SELECT device, path FROM provenance WHERE hash = ?1 ORDER BY path")?;
    let rows = stmt
        .query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        println!("no duplicates");
    }
    for (hash, size, n) in rows {
        println!(
            "{}  {n} copies × {}  (wasted {})",
            &hash[..12],
            human_bytes(size),
            human_bytes((n - 1) * size)
        );
        for row in paths_stmt.query_map([&hash], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (device, path) = row?;
            println!("    {device}:{path}");
        }
    }
    Ok(())
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * 6371.0 * a.sqrt().asin()
}

pub fn human_bytes(n: i64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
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

    #[test]
    fn distance() {
        // Lisbon → Porto ≈ 274 km
        let d = haversine_km(38.7223, -9.1393, 41.1579, -8.6291);
        assert!((d - 274.0).abs() < 5.0, "{d}");
    }

    #[test]
    fn latlon() {
        assert!(parse_latlon("38.72,-9.14").is_ok());
        assert!(parse_latlon("91,0").is_err());
        assert!(parse_latlon("nope").is_err());
    }

    #[test]
    fn bytes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
    }
}
