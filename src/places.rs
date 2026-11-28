//! Place names for `--near`: an offline gazetteer of cities and towns from
//! GeoNames, embedded in the binary (regenerate with `scripts/places.py`).
//!
//! A name resolves to the most populous place called that, preferring places
//! whose main name matches over places that only have it as an alternate
//! name. Qualifiers after commas narrow the choice by country or region:
//! `Paris, Texas`, `Paris, US`, `Portland, Maine, USA`.

use std::collections::HashMap;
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
            country_names: HashMap::new(),
        };
        for c in rows(COUNTRIES) {
            let [code, iso3, name, aliases] = c[..] else {
                panic!("malformed countries.tsv row: {c:?}");
            };
            g.country_names.insert(code, name);
            for n in [code, iso3, name].into_iter().chain(aliases.split(',')) {
                if !n.is_empty() {
                    g.countries.insert(fold(n), code);
                }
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

/// Whether `qualifier` (already folded) names the place's country or region.
fn qualifies(g: &Gazetteer, place: &Place, qualifier: &str) -> bool {
    g.countries.get(qualifier) == Some(&place.country)
        || (!place.region.is_empty() && fold(place.region) == qualifier)
        || (!place.region_code.is_empty() && fold(place.region_code) == qualifier)
}

/// The place `query` names: `NAME[, REGION or COUNTRY]...`.
pub fn lookup(query: &str) -> Result<&'static Place, String> {
    let mut parts = query.split(',').map(fold);
    let name = parts.next().unwrap_or_default();
    let qualifiers: Vec<String> = parts.collect();
    if name.is_empty() || qualifiers.iter().any(String::is_empty) {
        return Err("expected a place name, e.g. `Paris` or `Paris, Texas`".into());
    }
    let g = gazetteer();
    let unknown = || format!("unknown place {:?}", query.trim());
    let candidates = g.by_name.get(&name).ok_or_else(unknown)?;
    let matching = candidates.iter().filter(|(i, _)| {
        let p = &g.places[*i as usize];
        qualifiers.iter().all(|q| qualifies(g, p, q))
    });
    // Indexes ascend and places are most populous first, so the first match
    // of each kind is the most populous one.
    let (mut main, mut other) = (None, None);
    for &(i, is_main) in matching {
        let slot = if is_main { &mut main } else { &mut other };
        slot.get_or_insert(i);
        if main.is_some() {
            break;
        }
    }
    main.or(other)
        .map(|i| &g.places[i as usize])
        .ok_or_else(unknown)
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
    fn unknown_and_malformed_names_are_errors() {
        assert_eq!(place("Xyzzyville"), "unknown place \"Xyzzyville\"");
        assert!(lookup("").is_err());
        assert!(lookup("Paris,").is_err());
        assert!(lookup(" , France").is_err());
    }
}
