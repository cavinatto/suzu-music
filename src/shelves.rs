//! What the home page shows. Spotify no longer gives new apps its own suggestions, so the day's
//! shelves come from the songs already stored here, drawn again every day.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::{api::Row, state::Track};

/// Items on a shelf, and the fewest that make one.
const LENGTH: usize = 20;
const LEAST: usize = 5;
/// Shelves of the day, out of the ones that can be made.
const PER_DAY: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
/// `Columns` are songs too, in small rows at the top of the page.
pub enum Kind { Songs, Albums, Artists, Columns }

#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    pub heading: String,
    pub kind: Kind,
    pub items: Vec<Track>,
}

impl Shelf {
    pub fn new(heading: impl Into<String>, kind: Kind, items: Vec<Track>) -> Self {
        Self { heading: heading.into(), kind, items }
    }
}

/// An album or single, with the day it came out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub date: String,
    pub album: Track,
}

/// The latest releases of the person's artists, looked up once a day.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Releases {
    pub looked_at: NaiveDate,
    pub found: Vec<Release>,
}

/// The same day always draws the same.
struct Draw(u64);

impl Draw {
    fn next(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Up to `length` of them, in a drawn order.
    fn take<T>(&mut self, mut from: Vec<T>, length: usize) -> Vec<T> {
        let length = length.min(from.len());
        for i in 0..length {
            let other = i + (self.next() % (from.len() - i) as u64) as usize;
            from.swap(i, other);
        }
        from.truncate(length);
        from
    }
}

/// The album of a song, as a card.
pub fn album_of(track: &Track) -> Track {
    Track { uri: track.album_uri.clone(), name: track.album.clone(), album: String::new(), album_uri: String::new(), duration_ms: 0.0, ..track.clone() }
}

/// `rows` are the songs in the person's lists, and `heard` the addresses in the history.
pub fn of_the_day<'a>(rows: impl Iterator<Item = &'a Row>, heard: &HashSet<&str>, today: NaiveDate) -> Vec<Shelf> {
    let mut draw = Draw(today.num_days_from_ce() as u64);
    let mut seen = HashSet::new();
    let rows: Vec<&Row> = rows.filter(|r| seen.insert(r.track.uri.as_str())).collect();
    let songs = |rows: Vec<&Row>| rows.into_iter().map(|r| r.track.clone()).collect::<Vec<_>>();
    let day = |r: &Row| DateTime::parse_from_rfc3339(&r.added).ok().map(|d| d.date_naive());

    let (mut albums, mut artists) = (HashMap::<&str, Vec<&Row>>::new(), HashMap::<&str, Vec<&Row>>::new());
    let mut years = HashMap::<i32, Vec<&Row>>::new();
    let mut forgotten = vec![];
    for row in &rows {
        for (group, uri) in [(&mut albums, &row.track.album_uri), (&mut artists, &row.track.artist_uri)] {
            if !uri.is_empty() {
                group.entry(uri).or_default().push(row);
            }
        }
        let Some(added) = day(row) else { continue };
        let ago = (today - added).num_days();
        if ago > 60 && !heard.contains(row.track.uri.as_str()) {
            forgotten.push(*row);
        }
        // Two weeks around this day, in the years before.
        let years_ago = (ago as f64 / 365.25).round();
        if years_ago >= 1.0 && (ago as f64 - years_ago * 365.25).abs() <= 14.0 {
            years.entry(today.year() - years_ago as i32).or_default().push(row);
        }
    }
    // A map has no order of its own, and the draw needs one.
    let sorted = |group: HashMap<&str, Vec<&'a Row>>, least: usize| {
        let mut group: Vec<_> = group.into_iter().filter(|(_, rows)| rows.len() >= least).collect();
        group.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
        group.into_iter().map(|(_, rows)| rows).collect::<Vec<_>>()
    };
    let mut albums = sorted(albums, 2);
    albums.truncate(3 * LENGTH);
    let albums = draw.take(albums, LENGTH).into_iter().map(|rows| album_of(&rows[0].track)).collect();
    let mut artists = sorted(artists, LEAST);
    artists.truncate(LENGTH);
    let artist = draw.take(artists, 1).pop().unwrap_or_default();
    // Guests come in the same text, and a song without them has the name alone.
    let name = artist.iter().map(|r| r.track.artist.as_str()).min_by_key(|a| a.len()).unwrap_or_default();
    let mut years: Vec<_> = years.into_iter().filter(|(_, rows)| rows.len() >= LEAST).collect();
    years.sort_by_key(|(year, _)| *year);
    let (year, saved) = draw.take(years, 1).pop().unwrap_or_default();

    let shelves = vec![
        Shelf::new("Long time no hear", Kind::Songs, songs(draw.take(forgotten, LENGTH))),
        Shelf::new("Today's draw", Kind::Songs, songs(draw.take(rows, LENGTH))),
        Shelf::new("Albums you know by heart", Kind::Albums, albums),
        Shelf::new(format!("A day with {name}"), Kind::Songs, songs(draw.take(artist, LENGTH))),
        Shelf::new(format!("Around this day in {year}"), Kind::Songs, songs(draw.take(saved, LENGTH))),
    ];
    draw.take(shelves.into_iter().filter(|s| s.items.len() >= LEAST).collect(), PER_DAY)
}

/// The releases of the last three months, newest first, one of each artist before a second one.
pub fn just_released(releases: &Releases, today: NaiveDate) -> Option<Shelf> {
    let mut found: Vec<_> = releases.found.iter()
        // Spotify may only know the month or the year.
        .filter_map(|r| Some((NaiveDate::parse_from_str(&r.date, "%Y-%m-%d").ok()?, &r.album)))
        .filter(|(date, _)| (0..=90).contains(&(today - *date).num_days())).collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.uri.cmp(&b.1.uri)));
    found.dedup_by(|a, b| a.1.uri == b.1.uri);
    let mut times = HashMap::<&str, usize>::new();
    let mut found: Vec<_> = found.into_iter().map(|(_, album)| {
        let time = times.entry(&album.artist_uri).or_default();
        *time += 1;
        (*time, album.clone())
    }).collect();
    found.sort_by_key(|(time, _)| *time);
    let items: Vec<_> = found.into_iter().map(|(_, album)| album).take(LENGTH).collect();
    (items.len() >= LEAST).then(|| Shelf::new("Just released", Kind::Albums, items))
}

/// Artists worth asking for news: the ones heard the most lately and the ones with more songs saved.
pub fn followed<'a>(top: &'a [Track], rows: impl Iterator<Item = &'a Row>) -> Vec<String> {
    let mut count = HashMap::<&str, usize>::new();
    for row in rows.filter(|r| !r.track.artist_uri.is_empty()) {
        *count.entry(&row.track.artist_uri).or_default() += 1;
    }
    let mut saved: Vec<_> = count.into_iter().filter(|(_, songs)| *songs > 1).collect();
    saved.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut seen = HashSet::new();
    top.iter().map(|t| t.uri.as_str()).chain(saved.into_iter().map(|(uri, _)| uri))
        .filter(|uri| seen.insert(*uri)).take(30).map(Into::into).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn row(n: usize, added: &str) -> Row {
        let track = Track {
            uri: format!("song{n}"), name: format!("Song {n}"), artist: if n.is_multiple_of(2) { "Aki, Guest" } else { "Aki" }.into(),
            artist_uri: format!("artist{}", n % 3), album: format!("Album {}", n / 4), album_uri: format!("album{}", n / 4), ..Track::default()
        };
        Row { position: n as u64, track, added: format!("{added}T12:00:00Z") }
    }

    #[test]
    fn every_day_draws_again() {
        let rows: Vec<_> = (0..200).map(|n| row(n, if n < 20 { "2024-12-20" } else { "2026-11-20" })).collect();
        let heard = HashSet::from(["song0", "song1"]);
        let at = |date: &str| of_the_day(rows.iter(), &heard, day(date));
        let today = at("2026-12-26");
        assert_eq!(today.len(), PER_DAY);
        assert_eq!(today, at("2026-12-26"));
        assert_ne!(today, at("2026-12-27"));
        // In a few days, everything that can be made shows up.
        let week: Vec<_> = (20..30).flat_map(|d| at(&format!("2026-12-{d}"))).collect();
        let of = |heading: &str| week.iter().filter(|s| s.heading == heading).collect::<Vec<_>>();
        for shelf in of("Long time no hear") {
            assert!(shelf.items.len() == 18 && shelf.items.iter().all(|t| !heard.contains(t.uri.as_str())));
        }
        for heading in ["Long time no hear", "Today's draw", "Albums you know by heart", "A day with Aki", "Around this day in 2024"] {
            assert!(!of(heading).is_empty(), "{heading}");
        }
        assert!(of("Albums you know by heart")[0].items.iter().all(|a| a.uri.starts_with("album") && a.name.starts_with("Album")));
        // Too little to choose from.
        assert!(of_the_day(rows[..4].iter(), &heard, day("2026-12-26")).is_empty());
    }

    #[test]
    fn only_what_is_new_and_every_artist_first() {
        let release = |n: usize, artist: &str, date: &str| Release {
            date: date.into(), album: Track { uri: format!("album{n}"), artist_uri: artist.into(), ..Track::default() },
        };
        let mut releases = Releases { found: vec![
            release(1, "a", "2026-12-20"), release(2, "a", "2026-12-19"), release(3, "b", "2026-11-01"), release(4, "c", "2025"),
            release(5, "c", "2026-01-01"), release(6, "d", "2027-01-05"), release(7, "e", "2026-12-01"), release(1, "a", "2026-12-20"),
        ], ..Releases::default() };
        assert_eq!(just_released(&releases, day("2026-12-26")), None);
        releases.found.push(release(8, "f", "2026-12-26"));
        let uris: Vec<_> = just_released(&releases, day("2026-12-26")).unwrap().items.into_iter().map(|a| a.uri).collect();
        assert_eq!(uris, ["album8", "album1", "album7", "album3", "album2"]);
    }
}
