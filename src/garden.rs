//! The garden: one flower per month, which opens a little with each day of music. It comes from
//! the history and stays on this computer.

use std::{collections::HashMap, fmt::Write};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::{history::Played, state::Track};

/// Under 1 KB once saved, so every month stays for good.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Month {
    pub year: i32,
    pub month: u32,
    /// One bit for each day with music, the first day in the lowest.
    pub days: u32,
    pub plays: u32,
    pub ms: f64,
    pub best_day: u32,
    pub best_ms: f64,
    pub song: Track,
    /// The most played song of the most played artist, for the cover, with only the artist's name.
    pub artist: Track,
}

impl Month {
    pub fn heard(&self) -> u32 {
        self.days.count_ones()
    }

    pub fn first_day(&self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1).unwrap_or_default()
    }

    pub fn length(&self) -> u32 {
        self.first_day().num_days_in_month().into()
    }

    fn new(year: i32, month: u32, plays: &[(u32, &Track)]) -> Self {
        let mut by_day = [0.0; 32];
        // Plays and time of each song and artist.
        let (mut songs, mut artists) = (HashMap::<&str, (u32, f64)>::new(), HashMap::<&str, (u32, f64)>::new());
        for (day, track) in plays {
            by_day[*day as usize] += track.duration_ms;
            for (count, uri) in [(&mut songs, &track.uri), (&mut artists, &track.artist_uri)] {
                if !uri.is_empty() {
                    let (plays, ms) = count.entry(uri).or_default();
                    *plays += 1;
                    *ms += track.duration_ms;
                }
            }
        }
        let most = |count: &HashMap<&str, (u32, f64)>| count.iter()
            .max_by(|a, b| a.1.0.cmp(&b.1.0).then(a.1.1.total_cmp(&b.1.1)).then(b.0.cmp(a.0))).map(|(uri, _)| uri.to_string()).unwrap_or_default();
        let (song, artist) = (most(&songs), most(&artists));
        let theirs = || plays.iter().map(|(_, t)| *t).filter(|t| !artist.is_empty() && t.artist_uri == artist);
        // Guests come in the same text, and a song without them has the name alone.
        let name = theirs().map(|t| &t.artist).min_by_key(|a| a.len()).cloned().unwrap_or_default();
        let cover = theirs().max_by_key(|t| songs.get(t.uri.as_str()).map(|s| s.0)).cloned().unwrap_or_default();
        let best_day = (1..32).max_by(|a, b| by_day[*a].total_cmp(&by_day[*b])).unwrap_or(1);
        Self {
            year,
            month,
            days: plays.iter().fold(0, |days, (day, _)| days | 1 << (day - 1)),
            plays: plays.len() as u32,
            ms: by_day.iter().sum(),
            best_day: best_day as u32,
            best_ms: by_day[best_day],
            // What comes from the player may not say the album.
            song: plays.iter().map(|(_, t)| *t).filter(|t| t.uri == song).max_by_key(|t| !t.album_uri.is_empty()).cloned().unwrap_or_default(),
            artist: Track { name: name.clone(), artist: name, ..cover },
        }
    }
}

fn local(at: i64) -> DateTime<Local> {
    Local.timestamp_millis_opt(at).single().unwrap_or_default()
}

pub fn year_and_month(at: i64) -> (i32, u32) {
    let day = local(at);
    (day.year(), day.month())
}

/// The plays come newest first, and so do the months.
pub fn months(plays: &[Played]) -> Vec<Month> {
    plays.chunk_by(|a, b| year_and_month(a.at) == year_and_month(b.at)).map(|plays| {
        let (year, month) = year_and_month(plays[0].at);
        let plays: Vec<_> = plays.iter().map(|p| (local(p.at).day(), &p.track)).collect();
        Month::new(year, month, &plays)
    }).collect()
}

/// The flower of a month. Every petal is there from the first day: closed, they make a bud.
/// With every day heard, it is the same flower as in the app.
fn flower(heard: u32, length: u32) -> String {
    let full = f64::from(heard) / f64::from(length.max(1));
    let stem = if heard == 0 { 120.0 } else { 300.0 * (0.5 + f64::from(heard) * 0.05).min(1.0) };
    let top = 492.0 - stem;
    let mut svg = format!(r##"<path d="M240 492q-12 {} 0 {}" stroke="#5d6d3f" stroke-width="6.5" fill="none" stroke-linecap="round"/>"##, -stem / 2.0, -stem);
    if heard == 0 {
        let _ = write!(svg, r##"<path transform="translate(240 {top}) scale(1.5)" d="M0 4q-26 -6 -30 -24q26 2 30 24q26 -6 30 -24q-26 2 -30 24" fill="#5d6d3f"/>"##);
        return svg;
    }
    let open = 0.1 + 0.9 * full.powf(0.7);
    let _ = write!(svg, r#"<g transform="translate(240 {top}) scale({:.3})">"#, 0.52 + 0.48 * full.sqrt());
    // Closed, every part points up.
    let angle = |x: f64, y: f64| x.atan2(-y).to_degrees();
    let turn = |x, y| -angle(x, y) * (1.0 - open);
    // The threads show up from the middle to the sides.
    let mut threads = THREADS;
    threads.sort_by(|a, b| angle(a[2], a[3]).abs().total_cmp(&angle(b[2], b[3]).abs()));
    let shown = (full * 1.3 * THREADS.len() as f64).round() as usize;
    for [a, b, x, y] in threads.into_iter().take(shown) {
        let _ = write!(svg, r##"<g transform="rotate({:.1})"><path d="M0 0Q{a} {b} {x} {y}" stroke="#ff7a86" stroke-width="1.5" fill="none" opacity=".85"/><circle cx="{x}" cy="{y}" r="3" fill="#F0BE5A"/></g>"##, turn(x, y));
    }
    for ([a, b, x, y, c, d], color) in PETALS.into_iter().zip(["#D7263D", "#A8172C", "#EE3F52"].into_iter().cycle()) {
        let _ = write!(svg, r#"<path transform="rotate({:.1})" d="M0 0Q{a} {b} {x} {y}Q{c} {d} 0 0Z" fill="{color}" opacity=".93"/>"#, turn(a, b));
    }
    svg + r##"<ellipse cy="6" rx="10" ry="13" fill="#6b7c49"/></g>"##
}

/// Where things go in the picture of the garden, in its own pixels.
pub struct Field {
    pub width: f64,
    pub height: f64,
    pub ground: f64,
    /// The flower in front of the moon.
    pub hero: f64,
    pub hero_scale: f64,
    /// The top corners are round, as the page has them.
    pub corner: f64,
}

/// One flower at night, in front of the moon. Nothing else grows here, so the month is easy to read.
pub fn field(at: &Field, month: &Month) -> String {
    let Field { width: w, height: h, ground, hero, hero_scale: k, corner } = *at;
    // Always the same sky, whatever the day.
    let mut seed = 7_u64;
    let mut chance = || {
        seed = seed * 16807 % 2_147_483_647;
        seed as f64 / 2_147_483_647.0
    };
    let mut svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}"><defs>
<linearGradient id="sky" x2="0" y2="1"><stop stop-color="#12070d"/><stop offset=".6" stop-color="#3a0f1c"/><stop offset="1" stop-color="#6a2026"/></linearGradient>
<linearGradient id="earth" x2="0" y2="1"><stop stop-color="#1f0b12"/><stop offset="1" stop-color="#111011"/></linearGradient>
<radialGradient id="glow"><stop offset=".45" stop-color="#ffb27a" stop-opacity=".32"/><stop offset="1" stop-color="#ffb27a" stop-opacity="0"/></radialGradient>
<linearGradient id="moon" x2="0" y2="1"><stop stop-color="#ffe8c4"/><stop offset="1" stop-color="#ef9a6a"/></linearGradient>
<clipPath id="page"><rect width="{w}" height="{}" rx="{corner}"/></clipPath></defs><g clip-path="url(#page)"><rect width="{w}" height="{h}" fill="url(#sky)"/>"##, h + corner);
    for _ in 0..(w / 40.0) as u32 {
        let _ = write!(svg, r##"<circle cx="{:.0}" cy="{:.0}" r="{:.1}" fill="#ffe9d0" opacity="{:.2}"/>"##, chance() * w, chance() * ground * 0.6, 0.5 + chance() * 1.1, 0.15 + chance() * 0.5);
    }
    let moon = ground - 295.0 * k;
    let _ = write!(svg, r##"<circle cx="{hero}" cy="{moon}" r="{}" fill="url(#glow)"/><circle cx="{hero}" cy="{moon}" r="{}" fill="url(#moon)"/>"##, 333.0 * k, 172.0 * k);
    let _ = write!(svg, r#"<g transform="translate({:.1} {:.1}) scale({k:.3})">{}</g>"#, hero - 240.0 * k, ground + 6.0 - 492.0 * k, flower(month.heard(), month.length()));
    // A low hill, highest under the flower, which hides the end of the stem.
    let _ = write!(svg, r#"<path d="M0 {low}C{:.0} {low} {:.0} {ground} {hero} {ground}Q{:.0} {ground} {w} {:.0}V{h}H0z" fill="url(#earth)"/>"#,
        hero * 0.4, hero * 0.7, (hero + w) / 2.0, ground + 10.0, low = ground + 34.0 * k);
    svg + "</g></svg>"
}

/// The button of the garden: a sprout inside a ring that closes with the days heard.
pub fn icon(heard: u32, length: u32, color: &str) -> String {
    let around = std::f64::consts::TAU * 9.3;
    let done = around * f64::from(heard) / f64::from(length.max(1));
    let ring = if heard == 0 { String::new() } else {
        format!(r##"<circle cx="12" cy="12" r="9.3" fill="none" stroke="#D9A441" stroke-width="1.6" stroke-linecap="round" stroke-dasharray="{done:.2} {around:.2}" transform="rotate(-90 12 12)"/>"##)
    };
    format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><circle cx="12" cy="12" r="9.3" fill="none" stroke="#6E4F57" stroke-width="1.5"/>{ring}<path d="M12 17V12.3M12 12.3C9.8 12.3 8.2 11 8 8.7C10.4 8.8 11.9 10.1 12 12.3M12 12.3C14.2 12.3 15.8 11 16 8.7C13.6 8.8 12.1 10.1 12 12.3" fill="none" stroke="{color}" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/></svg>"##)
}

/// Fills in the months without music, so there is always a bed for the whole last year.
pub fn with_empty_months(garden: Vec<Month>) -> Vec<Month> {
    let Some(now) = garden.first().map(|m| (m.year, m.month)) else { return garden };
    let place = |year: i32, month: u32| (now.0 * 12 + now.1 as i32) - (year * 12 + month as i32);
    let last = garden.last().map_or(0, |m| place(m.year, m.month)).max(11);
    let mut garden = garden.into_iter().peekable();
    (0..=last).map(|back| garden.next_if(|m| place(m.year, m.month) == back).unwrap_or_else(|| {
        let months = now.0 * 12 + now.1 as i32 - 1 - back;
        Month { year: months.div_euclid(12), month: months.rem_euclid(12) as u32 + 1, ..Month::default() }
    })).collect()
}

// The parts of assets/higanbana.svg, from the point where they meet: a curve and its end.
const THREADS: [[f64; 4]; 26] = [
    [-145.9, 39.6, -184.2, 112.4],
    [-151.4, 22.1, -201.9, 89.8],
    [-153.7, 4.2, -215.4, 65.1],
    [-152.8, -13.8, -224.5, 39.2],
    [-148.9, -31.6, -229.1, 12.6],
    [-141.8, -48.7, -228.9, -14.3],
    [-131.9, -64.8, -224.1, -41.1],
    [-119.3, -79.6, -214.6, -66.8],
    [-104.2, -92.8, -200.8, -91.2],
    [-87.0, -103.9, -182.9, -113.8],
    [-68.0, -113.0, -161.2, -134.1],
    [-47.6, -119.8, -136.2, -151.6],
    [-26.3, -124.2, -108.4, -165.9],
    [26.3, -124.2, 108.4, -165.9],
    [47.6, -119.8, 136.2, -151.6],
    [68.0, -113.0, 161.2, -134.1],
    [87.0, -103.9, 182.9, -113.8],
    [104.2, -92.8, 200.8, -91.2],
    [119.3, -79.6, 214.6, -66.8],
    [131.9, -64.8, 224.1, -41.1],
    [141.8, -48.7, 228.9, -14.3],
    [148.9, -31.6, 229.1, 12.6],
    [152.8, -13.8, 224.5, 39.2],
    [153.7, 4.2, 215.4, 65.1],
    [151.4, 22.1, 201.9, 89.8],
    [145.9, 39.6, 184.2, 112.4],
];

/// A curve and the tip, and the curve back.
const PETALS: [[f64; 6]; 22] = [
    [-143.1, 29.6, -117.9, 57.6, -126.7, 6.9],
    [-171.6, 11.7, -148.3, -49.7, -147.4, -11.8],
    [-196.1, -13.2, -179.1, 30.9, -163.5, -35.9],
    [-143.1, -29.6, -103.5, -73.9, -115.6, -43.1],
    [-157.8, -56.4, -159.0, -15.8, -123.0, -67.7],
    [-165.1, -87.8, -91.7, -129.8, -123.2, -95.2],
    [-109.0, -81.7, -123.6, -48.9, -76.9, -82.8],
    [-106.4, -111.0, -31.2, -128.8, -69.2, -107.3],
    [-94.6, -141.6, -130.2, -105.4, -53.5, -131.7],
    [-48.8, -114.2, 18.2, -111.5, -19.8, -102.8],
    [-29.5, -139.2, -71.4, -117.5, 1.1, -121.5],
    [-1.5, -161.3, 81.6, -134.3, 29.0, -136.8],
    [23.1, -119.5, -18.2, -111.5, 42.0, -98.2],
    [54.4, -133.9, 113.9, -92.2, 71.2, -106.4],
    [91.9, -142.7, 35.6, -147.2, 104.6, -109.2],
    [89.4, -96.3, 123.6, -48.9, 93.7, -70.2],
    [125.3, -96.8, 80.3, -113.7, 124.2, -66.2],
    [163.4, -89.9, 181.7, -18.2, 155.1, -55.4],
    [134.4, -50.1, 103.5, -73.9, 123.1, -25.4],
    [166.3, -36.6, 156.7, 27.1, 147.6, -9.9],
    [195.9, -15.8, 169.5, -56.8, 168.7, 11.4],
    [147.3, 8.2, 117.9, 57.6, 123.1, 25.4],
];

#[cfg(test)]
mod tests {
    use super::*;

    fn play(uri: &str, artist: &str, minutes: f64, day: (i32, u32, u32)) -> Played {
        let at = Local.with_ymd_and_hms(day.0, day.1, day.2, 12, 0, 0).unwrap().timestamp_millis();
        let track = Track { uri: uri.into(), artist: artist.into(), artist_uri: artist.split(',').next().unwrap().into(), duration_ms: minutes * 60_000.0, ..Track::default() };
        Played::new(track, at)
    }

    #[test]
    fn a_month_tells_what_played_most() {
        let mut plays = vec![
            play("s1", "Hana, Guest", 3.0, (2026, 12, 20)), play("s2", "Hana", 3.0, (2026, 12, 20)), play("s3", "Aki", 9.0, (2026, 12, 3)),
            play("s3", "Aki", 9.0, (2026, 12, 3)), play("s1", "Hana, Guest", 3.0, (2026, 12, 1)), play("old", "Aki", 4.0, (2026, 11, 30)),
        ];
        plays[4].track.album_uri = "album".into();
        let months = months(&plays);
        let [december, november] = &months[..] else { panic!() };
        assert_eq!((december.year, december.month, december.length(), december.heard(), december.plays), (2026, 12, 31, 3, 5));
        assert_eq!((december.days, december.best_day, december.best_ms), (1 | 1 << 2 | 1 << 19, 3, 1_080_000.0));
        // Hana has three plays against two. Among the songs, the tie goes to the longer time.
        assert_eq!((december.artist.name.as_str(), december.song.uri.as_str()), ("Hana", "s3"));
        assert_eq!((november.month, november.length(), november.song.uri.as_str()), (11, 30, "old"));
    }

    #[test]
    fn months_without_music_have_an_empty_bed() {
        let month = |year, month, plays| Month { year, month, plays, ..Month::default() };
        let filled = with_empty_months(vec![month(2027, 2, 9), month(2026, 12, 7), month(2025, 11, 5)]);
        let shown: Vec<_> = filled.iter().map(|m| (m.year, m.month, m.plays)).collect();
        assert_eq!(shown[..4], [(2027, 2, 9), (2027, 1, 0), (2026, 12, 7), (2026, 11, 0)]);
        assert_eq!((shown.len(), shown[15]), (16, (2025, 11, 5)));
        assert_eq!(with_empty_months(vec![month(2026, 12, 0)]).last().map(|m| (m.year, m.month)), Some((2026, 1)));
    }

    #[test]
    fn the_flower_opens_little_by_little() {
        let parts = |heard| flower(heard, 31).matches("<path").count() - 1;
        let counts: Vec<_> = (1..=31).map(parts).collect();
        assert!(counts.is_sorted() && counts[0] >= PETALS.len(), "{counts:?}");
        assert_eq!(counts[30], THREADS.len() + PETALS.len());
        assert!(!flower(31, 31).contains("rotate(1") && flower(28, 28) == flower(31, 31));
        let at = Field { width: 700.0, height: 400.0, ground: 320.0, hero: 560.0, hero_scale: 0.6, corner: 10.0 };
        for heard in 0..=31 {
            let month = Month { year: 2026, month: 12, days: (1_u64 << heard).wrapping_sub(1) as u32, ..Month::default() };
            assert!(slint::Image::load_from_svg_data(field(&at, &month).as_bytes()).is_ok());
            assert!(slint::Image::load_from_svg_data(icon(heard, 31, "#F4E9E6").as_bytes()).is_ok());
        }
    }
}
