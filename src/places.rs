//! Place names for `--near`: an offline gazetteer of cities and towns from
//! GeoNames, embedded in the binary (regenerate with `scripts/places.py`).
//!
//! A name resolves to the most populous place called that, preferring places
//! whose main name matches over places that only have it as an alternate
//! name. Qualifiers after commas narrow the choice by country or region:
//! `Paris, Texas`, `Paris, US`, `Portland, Maine, USA`. A qualifier that is
//! the country of some of those places and the region of others is an error.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::OnceLock;

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const PLACES: &str = include_str!("../data/places.tsv");
const COUNTRIES: &str = include_str!("../data/countries.tsv");

#[derive(Debug)]
pub struct Place {
    pub name: &'static str,
    /// ISO 3166-1 alpha-2.
    pub country: &'static str,
    /// First-level region (state, province), or empty.
    pub region: &'static str,
    /// The region's letter code, such as `TX`, or empty.
    region_code: &'static str,
    pub lat: f64,
    pub lon: f64,
}

impl fmt::Display for Place {
    /// `Paris, Texas, United States`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)?;
        if !self.region.is_empty() && fold(self.region) != fold(self.name) {
            write!(f, ", {}", self.region)?;
        }
        let country = gazetteer().country_names.get(self.country);
        write!(f, ", {}", country.copied().unwrap_or(self.country))
    }
}

struct Gazetteer {
    /// Most populous first.
    places: Vec<Place>,
    /// Folded name to indexes into `places`, ascending, and whether the name
    /// is the place's main one.
    by_name: HashMap<String, Vec<(u32, bool)>>,
    /// Folded country code, ISO3 code, name or alias to the alpha-2 code.
    countries: HashMap<String, &'static str>,
    /// Every folded country and region name and code.
    qualifiers: HashSet<String>,
    country_names: HashMap<&'static str, &'static str>,
}

fn rows(data: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    data.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.split('\t').collect())
}

fn gazetteer() -> &'static Gazetteer {
    static G: OnceLock<Gazetteer> = OnceLock::new();
    G.get_or_init(|| {
        let mut g = Gazetteer {
            places: Vec::new(),
            by_name: HashMap::new(),
            countries: HashMap::new(),
            qualifiers: HashSet::new(),
            country_names: HashMap::new(),
        };
        for c in rows(COUNTRIES) {
            // The aliases column is left out when there are none.
            let [code, iso3, name, ref aliases @ ..] = c[..] else {
                panic!("malformed countries.tsv row: {c:?}");
            };
            assert!(aliases.len() <= 1, "malformed countries.tsv row: {c:?}");
            g.country_names.insert(code, name);
            let aliases = aliases.iter().flat_map(|a| a.split(','));
            for n in [code, iso3, name].into_iter().chain(aliases) {
                g.countries.insert(fold(n), code);
                g.qualifiers.insert(fold(n));
            }
        }
        for c in rows(PLACES) {
            let [
                name,
                alternates,
                country,
                region,
                region_code,
                lat,
                lon,
                _population,
            ] = c[..]
            else {
                panic!("malformed places.tsv row: {c:?}");
            };
            g.qualifiers.extend(
                [region, region_code]
                    .into_iter()
                    .filter(|r| !r.is_empty())
                    .map(fold),
            );
            let i = g.places.len() as u32;
            let names = std::iter::once((name, true))
                .chain(alternates.split(',').map(|a| (a, false)))
                .filter(|(n, _)| !n.is_empty());
            for (n, main) in names {
                let entry = g.by_name.entry(fold(n)).or_default();
                // The script dropped duplicates, but folding here may differ.
                if entry.last().is_none_or(|(j, _)| *j != i) {
                    entry.push((i, main));
                }
            }
            g.places.push(Place {
                name,
                country,
                region,
                region_code,
                lat: lat.parse().expect("latitude in places.tsv"),
                lon: lon.parse().expect("longitude in places.tsv"),
            });
        }
        g
    })
}

/// Lowercase, without accents, with runs of spaces, hyphens and dots as one
/// space: `Saint-Étienne` and `saint etienne` are the same name.
fn fold(s: &str) -> String {
    let s: String = s
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c == '-' || c == '.' { ' ' } else { c })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How a qualifier (already folded) names a place: as its country, its
/// region, both (`Singapore`) or neither.
fn qualifies(g: &Gazetteer, place: &Place, qualifier: &str) -> (bool, bool) {
    let country = g.countries.get(qualifier) == Some(&place.country);
    let region = (!place.region.is_empty() && fold(place.region) == qualifier)
        || (!place.region_code.is_empty() && fold(place.region_code) == qualifier);
    (country, region)
}

/// A comma-separated part of a query: as typed (trimmed) and folded.
struct Part<'a> {
    typed: &'a str,
    folded: String,
}

impl Part<'_> {
    /// The parts as one folded name, and as typed.
    fn folded(parts: &[Part]) -> String {
        parts
            .iter()
            .map(|p| p.folded.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
    fn typed(parts: &[Part]) -> String {
        parts.iter().map(|p| p.typed).collect::<Vec<_>>().join(", ")
    }
}

/// A known country or region in a query, folded and as typed.
struct Qualifier {
    folded: String,
    typed: String,
}

/// `parts` split into known qualifiers, each one or more parts long, since
/// a name can contain commas (`Bonaire, Saint Eustatius and Saba`). Longer
/// qualifiers are tried first.
fn qualifiers(g: &Gazetteer, parts: &[Part]) -> Option<Vec<Qualifier>> {
    if parts.is_empty() {
        return Some(Vec::new());
    }
    (1..=parts.len().min(MAX_NAME_PARTS)).rev().find_map(|n| {
        let folded = Part::folded(&parts[..n]);
        if !g.qualifiers.contains(&folded) {
            return None;
        }
        let mut rest = qualifiers(g, &parts[n..])?;
        let typed = Part::typed(&parts[..n]);
        rest.insert(0, Qualifier { folded, typed });
        Some(rest)
    })
}

/// The most commas a name, region or country has in the data, plus one: no
/// name or qualifier is longer than this many parts.
const MAX_NAME_PARTS: usize = 3;
/// A name and qualifiers: more than any real place needs, and few enough
/// that trying every split stays cheap.
const MAX_PARTS: usize = 8;

/// The place `query` names: `NAME[, REGION or COUNTRY]...`.
pub fn lookup(query: &str) -> Result<&'static Place, String> {
    let parts: Vec<Part> = query
        .split(',')
        .map(|p| Part {
            typed: p.trim(),
            folded: fold(p),
        })
        .collect();
    if parts.iter().any(|p| p.folded.is_empty()) {
        return Err("expected a place name, e.g. `Paris` or `Paris, Texas`".into());
    }
    if parts.len() > MAX_PARTS {
        return Err(format!("too many commas: at most {}", MAX_PARTS - 1));
    }
    let g = gazetteer();
    // Names can contain commas too (`Mianzhu, Deyang, Sichuan`): the longest
    // name that the rest qualifies wins.
    for n in (1..=parts.len().min(MAX_NAME_PARTS)).rev() {
        let Some(candidates) = g.by_name.get(&Part::folded(&parts[..n])) else {
            continue;
        };
        let Some(qualifiers) = qualifiers(g, &parts[n..]) else {
            continue;
        };
        let matching: Vec<(&Place, bool)> = candidates
            .iter()
            .map(|&(i, is_main)| (&g.places[i as usize], is_main))
            .filter(|(p, _)| {
                qualifiers.iter().all(|q| {
                    let (country, region) = qualifies(g, p, &q.folded);
                    country || region
                })
            })
            .collect();
        // A place whose main name it is beats one with it as an alternate.
        let has_main = matching.iter().any(|(_, is_main)| *is_main);
        let eligible: Vec<&Place> = matching
            .into_iter()
            .filter(|(_, is_main)| *is_main || !has_main)
            .map(|(p, _)| p)
            .collect();
        let Some(&first) = eligible.first() else {
            continue;
        };
        check_unambiguous(g, query, &eligible, &qualifiers)?;
        // Places are most populous first.
        return Ok(first);
    }
    Err(format!("unknown place {:?}", query.trim()))
}

/// What a qualifier says about a place it fits.
#[derive(PartialEq)]
enum Meaning<'a> {
    Country,
    /// A region, by country and region name.
    Region(&'a str, &'a str),
}

/// Fails if a qualifier means different things for different places: the
/// country of some and the region of others (`CA` in `Richmond, CA`: Canada
/// or California?), or regions in different countries (`NE`: Nebraska or
/// Neuchâtel?). Population would pick, so ask instead. `places` are most
/// populous first.
fn check_unambiguous(
    g: &Gazetteer,
    query: &str,
    places: &[&Place],
    qualifiers: &[Qualifier],
) -> Result<(), String> {
    for q in qualifiers {
        // The most populous place for each meaning.
        let mut meanings: Vec<(Meaning, &Place)> = Vec::new();
        for &p in places {
            let meaning = match qualifies(g, p, &q.folded) {
                // Both at once (`Singapore`) is no reading of its own.
                (true, true) | (false, false) => continue,
                (true, false) => Meaning::Country,
                (false, true) => Meaning::Region(p.country, p.region),
            };
            if !meanings.iter().any(|(m, _)| *m == meaning) {
                meanings.push((meaning, p));
            }
        }
        if let [(m1, p1), (m2, p2), ..] = &meanings[..] {
            let describe = |m: &Meaning, p: &Place| match m {
                Meaning::Country => format!("the country of {p}"),
                Meaning::Region(..) => format!("the region of {p}"),
            };
            return Err(format!(
                "{:?} is ambiguous: {:?} is {} and {}; write the region or country out in full, \
                 or give both",
                query.trim(),
                q.typed,
                describe(m1, p1),
                describe(m2, p2),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(q: &str) -> String {
        lookup(q).map(|p| p.to_string()).unwrap_or_else(|e| e)
    }

    #[test]
    fn the_most_populous_place_of_a_name_wins() {
        assert_eq!(place("Paris"), "Paris, Île-de-France, France");
        let p = lookup("paris").unwrap();
        assert!((p.lat - 48.85).abs() < 0.1 && (p.lon - 2.35).abs() < 0.1);
    }

    #[test]
    fn qualifiers_narrow_by_country_or_region() {
        assert_eq!(place("Paris, Texas"), "Paris, Texas, United States");
        assert_eq!(place("Paris, TX"), "Paris, Texas, United States");
        assert_eq!(place("Paris, US"), "Paris, Texas, United States");
        assert_eq!(place("paris, usa"), "Paris, Texas, United States");
        assert_eq!(place("Paris,France"), "Paris, Île-de-France, France");
        assert_eq!(
            place("Paris, Texas, Germany"),
            "unknown place \"Paris, Texas, Germany\""
        );
    }

    #[test]
    fn names_match_without_case_accents_or_hyphens() {
        assert_eq!(place("München"), place("Munich"));
        assert_eq!(place("muenchen"), place("Munich"));
        assert_eq!(place("saint etienne"), place("Saint-Étienne"));
        assert_eq!(place("Tallinn"), "Tallinn, Harjumaa, Estonia");
    }

    #[test]
    fn a_main_name_beats_a_larger_place_that_only_has_it_as_an_alternate() {
        // GeoNames lists both as alternate names of larger cities, Tijuana
        // and Chattogram.
        assert_eq!(place("Zaragoza"), "Zaragoza, Aragon, Spain");
        assert_eq!(place("Islamabad"), "Islamabad, Pakistan");
        // An alternate name still finds a place when no main name matches.
        assert_eq!(place("Lisboa"), "Lisbon, Portugal");
    }

    #[test]
    fn names_in_scripts_without_letter_case_are_kept() {
        assert_eq!(place("東京"), place("Tokyo"));
        assert_eq!(place("القاهرة"), place("Cairo"));
    }

    #[test]
    fn spellings_that_fold_differently_both_resolve() {
        // Python's case folding equates these; castle's lookup doesn't.
        assert_eq!(place("Giessen"), place("Gießen"));
        assert_eq!(place("Weisswasser"), place("Weißwasser"));
    }

    #[test]
    fn a_qualifier_that_is_a_country_for_some_and_a_region_for_others_is_an_error() {
        let e = place("Richmond, CA");
        assert!(e.starts_with("\"Richmond, CA\" is ambiguous: \"CA\" is the country of Richmond, British Columbia, Canada and the region of Richmond, California, United States"), "{e}");
        let california = "Richmond, California, United States";
        assert_eq!(place("Richmond, CA, US"), california);
        assert_eq!(place("Richmond, California"), california);
        let canada = "Richmond, British Columbia, Canada";
        assert_eq!(place("Richmond, Canada"), canada);
        assert_eq!(place("Richmond, CA, Canada"), canada);
        // Only Canada has a Vancouver: CA is not ambiguous there.
        assert_eq!(
            place("Vancouver, CA"),
            "Vancouver, British Columbia, Canada"
        );
        // A qualifier that is both for the same place is fine.
        assert_eq!(place("Singapore, Singapore"), "Singapore, Singapore");
    }

    #[test]
    fn a_region_code_in_two_countries_is_an_error() {
        // No main name in the data has this yet, so build the places.
        let g = Gazetteer {
            places: Vec::new(),
            by_name: HashMap::new(),
            countries: HashMap::new(),
            qualifiers: HashSet::new(),
            country_names: HashMap::from([("US", "United States"), ("CH", "Switzerland")]),
        };
        let at = |country, region| Place {
            name: "Springfield",
            country,
            region,
            region_code: "NE",
            lat: 0.0,
            lon: 0.0,
        };
        let (nebraska, neuchatel) = (at("US", "Nebraska"), at("CH", "Neuchâtel"));
        let ne = [Qualifier {
            folded: "ne".into(),
            typed: "NE".into(),
        }];
        let e = check_unambiguous(&g, "Springfield, NE", &[&nebraska, &neuchatel], &ne);
        assert!(
            e.unwrap_err()
                .contains("\"NE\" is the region of Springfield, Nebraska")
        );
        // Two places in the same region are one meaning.
        assert!(check_unambiguous(&g, "Springfield, NE", &[&nebraska, &nebraska], &ne).is_ok());
    }

    #[test]
    fn no_name_or_qualifier_is_longer_than_max_name_parts() {
        let g = gazetteer();
        let parts = |s: &str| s.split(',').count();
        let longest = g
            .places
            .iter()
            .flat_map(|p| [parts(p.name), parts(p.region)])
            .chain(g.country_names.values().map(|n| parts(n)))
            .max();
        assert!(longest <= Some(MAX_NAME_PARTS), "{longest:?}");
    }

    #[test]
    fn many_commas_are_rejected_quickly() {
        let q = format!("Paris{}", ", CA".repeat(5000));
        assert!(lookup(&q).unwrap_err().starts_with("too many commas"));
        assert_eq!(
            place("Paris, Texas, US, Texas, US"),
            "Paris, Texas, United States"
        );
    }

    #[test]
    fn names_and_qualifiers_can_contain_commas() {
        let mianzhu = place("Mianzhu, Deyang, Sichuan");
        assert!(
            mianzhu.starts_with("Mianzhu, Deyang, Sichuan, "),
            "{mianzhu}"
        );
        assert_eq!(place("Mianzhu, Deyang, Sichuan, China"), mianzhu);
        let kralendijk = place("Kralendijk, BQ");
        assert!(
            kralendijk.ends_with("Bonaire, Saint Eustatius and Saba"),
            "{kralendijk}"
        );
        assert_eq!(
            place("Kralendijk, Bonaire, Saint Eustatius and Saba"),
            kralendijk
        );
        assert_eq!(
            place("Kralendijk,bonaire,saint eustatius and saba"),
            kralendijk
        );
    }

    #[test]
    fn unknown_and_malformed_names_are_errors() {
        assert_eq!(place("Xyzzyville"), "unknown place \"Xyzzyville\"");
        assert!(lookup("").is_err());
        assert!(lookup("Paris,").is_err());
        assert!(lookup(" , France").is_err());
    }
}
