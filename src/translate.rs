//! Lyrics in the language of Windows, or another one the person picks, and only once the person asks.
//! Google Translate goes first. This is the address its own pages use, not the paid API, and after
//! some songs in a row it refuses for a while: then Better Lyrics translates. The lines are all they get.

use std::{collections::{HashMap, HashSet}, fs, path::Path, sync::{LazyLock, Mutex}, time::{Duration, Instant}};

use serde_json::json;

use crate::{api, lyrics::Sources, storage};

/// Google refuses texts that are too long, and Better Lyrics too many lines. Almost every song fits in one.
const MAX_CHARS: usize = 4000;
const MAX_LINES: usize = 200;

/// Google said there were too many requests. Until then it isn't asked, so it lets go sooner.
static RESTING: Mutex<Option<Instant>> = Mutex::new(None);
const REST: Duration = Duration::from_secs(15 * 60);

/// The language of Windows, by the name Google gives it.
static LANGUAGE: LazyLock<String> = LazyLock::new(|| google_name(&windows_language()));

/// What the person can pick, and the name Google gives it. The first one follows Windows.
pub const LANGUAGES: [(&str, &str); 33] = [
    ("", "Same as Windows"), ("ar", "Arabic"), ("zh-CN", "Chinese (Simplified)"), ("zh-TW", "Chinese (Traditional)"),
    ("cs", "Czech"), ("da", "Danish"), ("nl", "Dutch"), ("en", "English"), ("tl", "Filipino"), ("fi", "Finnish"),
    ("fr", "French"), ("de", "German"), ("el", "Greek"), ("iw", "Hebrew"), ("hi", "Hindi"), ("hu", "Hungarian"),
    ("id", "Indonesian"), ("it", "Italian"), ("ja", "Japanese"), ("ko", "Korean"), ("ms", "Malay"), ("no", "Norwegian"),
    ("pl", "Polish"), ("pt", "Portuguese (Brazil)"), ("pt-PT", "Portuguese (Portugal)"), ("ro", "Romanian"),
    ("ru", "Russian"), ("es", "Spanish"), ("sv", "Swedish"), ("th", "Thai"), ("tr", "Turkish"), ("uk", "Ukrainian"),
    ("vi", "Vietnamese"),
];

/// Its place in `LANGUAGES`, or the one of Windows if it isn't there.
pub fn place(language: &str) -> usize {
    LANGUAGES.iter().position(|(code, _)| *code == language).unwrap_or(0)
}

/// One translation for each line, empty where it would only repeat it. Each line is asked once and
/// stays in `file`. The error is for the person to read. Slow: not for the window's own thread.
pub fn find(sources: &Sources, file: &Path, lines: &[String], language: &str) -> Result<Vec<String>, &'static str> {
    let to = if language.is_empty() { &LANGUAGE } else { language };
    translate(sources, &file.with_extension(format!("{to}.json")), lines, to, &RESTING).map_err(|e| match e {
        api::ApiError::Offline => "Couldn't reach the translation. Check the internet",
        _ => "Couldn't translate these lyrics right now",
    })
}

fn translate(sources: &Sources, file: &Path, lines: &[String], to: &str, resting: &Mutex<Option<Instant>>) -> Result<Vec<String>, api::ApiError> {
    let mut known: HashMap<String, String> = fs::read(file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let mut seen = HashSet::new();
    let mut missing: Vec<&str> = lines.iter().map(|l| l.trim())
        .filter(|l| l.chars().any(char::is_alphabetic) && !known.contains_key(*l) && seen.insert(*l)).collect();
    if !missing.is_empty() {
        let mut problem = None;
        // Each request is taken for one language: Korean sent along with Japanese comes back as nonsense.
        missing.sort_by_key(|l| writing(l));
        'asking: for group in missing.chunk_by(|a, b| writing(a) == writing(b)) {
            let mut rest = group;
            while !rest.is_empty() {
                let mut chars = 0;
                let fit = rest.iter().take_while(|l| { chars += l.chars().count() + 1; chars <= MAX_CHARS }).count().clamp(1, MAX_LINES);
                let (now, later) = rest.split_at(fit);
                match ask(sources, now, to, resting) {
                    Ok(texts) => known.extend(now.iter().map(|l| l.to_string()).zip(texts)),
                    // What already came is kept, and only the rest is asked next time.
                    Err(e) => { problem = Some(e); break 'asking }
                }
                rest = later;
            }
        }
        // Without the file, it only asks again next time.
        if !known.is_empty() {
            let _ = file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| storage::save(file, &known));
        }
        if let Some(problem) = problem {
            return Err(problem);
        }
    }
    Ok(lines.iter().map(|l| known.get(l.trim()).cloned().unwrap_or_default()).collect())
}

/// Korean, Japanese or Chinese, any other letters, and ours.
fn writing(line: &str) -> u8 {
    let has = |f: fn(char) -> bool| line.chars().any(f);
    if has(|c| matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}')) {
        0
    } else if has(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}')) {
        1
    } else if has(|c| c.is_alphabetic() && c > '\u{24F}' && !matches!(c, '\u{1E00}'..='\u{1EFF}' | '\u{FF00}'..='\u{FFEF}')) {
        2
    } else {
        3
    }
}

/// Google, or Better Lyrics when Google can't.
fn ask(sources: &Sources, lines: &[&str], to: &str, resting: &Mutex<Option<Instant>>) -> Result<Vec<String>, api::ApiError> {
    let rests = resting.lock().unwrap().is_some_and(|until| until > Instant::now());
    let google = if rests { None } else { Some(ask_google(&sources.google, lines, to)) };
    if let Some(Err(api::ApiError::RateLimit { .. })) = google {
        *resting.lock().unwrap() = Some(Instant::now() + REST);
    }
    let translated = match google {
        Some(Ok(texts)) => texts,
        _ => through_english(&sources.translator, lines, to)?,
    };
    Ok(translated.into_iter().zip(lines).map(|(new, old)| if new.to_lowercase() == old.to_lowercase() { String::new() } else { new }).collect())
}

/// Better Lyrics only translates from English or into it, so the other pairs go through it.
fn through_english(address: &str, lines: &[&str], to: &str) -> Result<Vec<String>, api::ApiError> {
    let guess = match writing(lines[0]) { 0 => "ko", 1 => "ja", _ => "en" };
    let (from, english) = ask_better(address, lines, guess, "en")?;
    if to == "en" {
        return Ok(english);
    }
    if from.split('-').next() == to.split('-').next() {
        return Ok(vec![String::new(); lines.len()]);
    }
    let english: Vec<_> = english.iter().map(String::as_str).collect();
    ask_better(address, &english, "en", to).map(|(_, translated)| translated)
}

/// The language the lines were in, and the lines in the other one. `guess` is for when it can't tell.
fn ask_better(address: &str, lines: &[&str], guess: &str, to: &str) -> Result<(String, Vec<String>), api::ApiError> {
    let response = api::connection().post(format!("{address}/translate"))
        .header("User-Agent", concat!("SuzuMusic/", env!("CARGO_PKG_VERSION"))).header("Content-Type", "application/json")
        .send(json!({"lines": lines, "from": guess, "to": to}).to_string()).map_err(api::network_error)?;
    if response.status() != 200 {
        return Err(api::ApiError::Other(format!("the translation answered with code {}", response.status().as_u16())));
    }
    let v = api::read_json(response)?;
    let answers = v["lines"].as_array().filter(|a| a.len() == lines.len())
        .ok_or_else(|| api::ApiError::Other("the translation came with other lines".into()))?;
    // A line with no translation is already in that language.
    let texts = answers.iter().zip(lines).map(|(a, line)| a["translation"].as_str().unwrap_or(line).trim().replace('\n', " ")).collect();
    Ok((v["detectedLang"].as_str().unwrap_or_default().into(), texts))
}

fn ask_google(address: &str, lines: &[&str], to: &str) -> Result<Vec<String>, api::ApiError> {
    let response = api::connection().post(format!("{address}/translate_a/single"))
        .header("User-Agent", concat!("SuzuMusic/", env!("CARGO_PKG_VERSION")))
        .query_pairs([("client", "gtx"), ("sl", "auto"), ("tl", to), ("dt", "t")])
        .send_form([("q", lines.join("\n"))]).map_err(api::network_error)?;
    if response.status() == 429 {
        return Err(api::ApiError::RateLimit { seconds: REST.as_secs() });
    }
    if response.status() != 200 {
        return Err(api::ApiError::Other(format!("the translation answered with code {}", response.status().as_u16())));
    }
    let v = api::read_json(response)?;
    // Already in the person's language.
    if v[2].as_str().is_some_and(|from| from.split('-').next() == to.split('-').next()) {
        return Ok(vec![String::new(); lines.len()]);
    }
    let text: String = v[0].as_array().into_iter().flatten().filter_map(|part| part[0].as_str()).collect();
    let translated: Vec<_> = text.split('\n').map(str::trim).collect();
    // One line more or less would put every other one under the wrong verse.
    if translated.len() != lines.len() {
        return Err(api::ApiError::Other("the translation came with other lines".into()));
    }
    Ok(translated.into_iter().map(String::from).collect())
}

/// "pt-BR" is "pt" there, and Chinese goes by its writing.
fn google_name(tag: &str) -> String {
    let language = tag.split('-').next().unwrap_or_default().to_lowercase();
    match language.as_str() {
        "" => "en".into(),
        "zh" if ["TW", "HK", "MO", "Hant"].iter().any(|place| tag.contains(place)) => "zh-TW".into(),
        "zh" => "zh-CN".into(),
        "pt" if tag == "pt-PT" => tag.into(),
        "nb" | "nn" => "no".into(),
        "fil" => "tl".into(),
        "he" => "iw".into(),
        _ => language,
    }
}

#[cfg(windows)]
fn windows_language() -> String {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut name = [0; 85];
    // SAFETY: Windows writes at most the whole buffer, and the length it returns counts the final zero.
    let length = unsafe { LCIDToLocaleName(u32::from(GetUserDefaultUILanguage()), Some(&mut name), 0) };
    String::from_utf16_lossy(&name[..usize::try_from(length - 1).unwrap_or(0)])
}

#[cfg(not(windows))]
fn windows_language() -> String { String::new() }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator::web::FakeApi;

    fn translate(sources: &Sources, file: &Path, lines: &[String], to: &str) -> Result<Vec<String>, api::ApiError> {
        super::translate(sources, file, lines, to, &Mutex::new(None))
    }

    #[test]
    fn asks_each_line_once_and_keeps_it() {
        let fake = FakeApi::open(0, None);
        let address = Sources::simulated(fake.port, std::path::PathBuf::new());
        let folder = std::env::temp_dir().join(format!("suzu-translate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let file = folder.join("one.pt.json");
        let lines = |all: &[&str]| all.iter().map(ToString::to_string).collect::<Vec<_>>();
        let song = lines(&["red", "", "♪", "blue ", "red", "la la"]);
        fake.respond(200, "", json!([[["vermelho\n", "red\n"], ["azul\n", "blue\n"], ["La la", "la la"]], null, "en"]));
        let whole = ["vermelho", "", "", "azul", "vermelho", ""];
        assert_eq!(translate(&address, &file, &song, "pt").unwrap(), whole);
        assert_eq!(fake.received_count("q=red%0Ablue%0Ala+la"), 1);
        // From the computer now, and only what is new is asked.
        assert_eq!(translate(&address, &file, &song, "pt").unwrap(), whole);
        assert_eq!(fake.received_count("/translate_a"), 1);
        fake.respond(200, "", json!([[["verde", "green"]], null, "en"]));
        assert_eq!(translate(&address, &file, &lines(&["red", "green"]), "pt").unwrap(), ["vermelho", "verde"]);

        // Already in that language, too many lines, or out of reach.
        fake.respond(200, "", json!([[["oi", "oi, tudo"]], null, "pt"]));
        assert_eq!(translate(&address, &folder.join("two"), &lines(&["oi, tudo"]), "pt").unwrap(), [""]);
        fake.respond(200, "", json!([[["a\nb\nc", "x\ny"]], null, "en"]));
        fake.respond(502, "", json!({}));
        assert!(translate(&address, &folder.join("three"), &lines(&["x", "y"]), "pt").is_err());
        assert!(!folder.join("three").exists());

        // Too many requests, and the other one is out too: keeps what came, and leaves Google alone for a while.
        let busy = Mutex::new(None);
        let mixed = lines(&["밤", "rain"]);
        fake.respond(200, "", json!([[["noite", "밤"]], null, "ko"]));
        fake.respond(429, "", json!({}));
        fake.respond(502, "", json!({}));
        assert!(super::translate(&address, &folder.join("busy"), &mixed, "pt", &busy).is_err());
        let asked = fake.received_count("/translate_a");
        fake.respond(502, "", json!({}));
        assert!(super::translate(&address, &folder.join("busy"), &mixed, "pt", &busy).is_err());
        assert_eq!(super::translate(&address, &folder.join("busy"), &lines(&["밤"]), "pt", &busy).unwrap(), ["noite"]);
        assert_eq!(fake.received_count("/translate_a"), asked);
        *busy.lock().unwrap() = Some(Instant::now());
        fake.respond(200, "", json!([[["chuva", "rain"]], null, "en"]));
        assert_eq!(super::translate(&address, &folder.join("busy"), &mixed, "pt", &busy).unwrap(), ["noite", "chuva"]);

        // Google refuses, and the same song comes from Better Lyrics, through English. The next one goes straight there.
        let better = |from: &str, text: Option<&str>| json!({"detectedLang": from, "lines": [{"translation": text, "needsTranslation": text.is_some()}]});
        let busy = Mutex::new(None);
        fake.respond(429, "", json!({}));
        fake.respond(200, "", better("ko", Some("night")));
        fake.respond(200, "", better("en", Some("noite")));
        assert_eq!(super::translate(&address, &folder.join("refused"), &lines(&["밤"]), "pt", &busy).unwrap(), ["noite"]);
        assert_eq!(fake.received_count(r#"{"from":"ko","lines":["밤"],"to":"en"}"#), 1);
        assert_eq!(fake.received_count(r#"{"from":"en","lines":["night"],"to":"pt"}"#), 1);
        let asked = fake.received_count("/translate_a");
        fake.respond(200, "", better("en", None));
        fake.respond(200, "", better("en", Some("chuva")));
        assert_eq!(super::translate(&address, &folder.join("next"), &lines(&["rain"]), "pt", &busy).unwrap(), ["chuva"]);
        fake.respond(200, "", better("ko", Some("night")));
        assert_eq!(super::translate(&address, &folder.join("english"), &lines(&["밤"]), "en", &busy).unwrap(), ["night"]);
        // Already in that language.
        fake.respond(200, "", better("ko", Some("night")));
        assert_eq!(super::translate(&address, &folder.join("korean"), &lines(&["밤"]), "ko", &busy).unwrap(), [""]);
        assert_eq!(fake.received_count("/translate_a"), asked);

        // Each writing goes on its own, and comes back to its own line.
        fake.respond(200, "", json!([[["noite", "밤"]], null, "ko"]));
        fake.respond(200, "", json!([[["flor", "桜"]], null, "ja"]));
        fake.respond(200, "", json!([[["chuva", "rain"]], null, "en"]));
        assert_eq!(translate(&address, &folder.join("mixed"), &lines(&["rain", "桜", "밤"]), "pt").unwrap(), ["chuva", "flor", "noite"]);

        // A very long song goes in parts.
        let long: Vec<_> = (0..3).map(|n| format!("{n}{}", "a".repeat(3000))).collect();
        for n in 0..3 {
            fake.respond(200, "", json!([[[format!("part {n}"), ""]], null, "en"]));
        }
        assert_eq!(translate(&address, &folder.join("four"), &long, "pt").unwrap(), ["part 0", "part 1", "part 2"]);
        fs::remove_dir_all(folder).unwrap();
    }

    /// Run it with `cargo test -- --ignored` when people say the translation stopped.
    #[test]
    #[ignore = "asks Google for real"]
    fn google_still_answers() {
        still_answers("google", &Mutex::new(None));
    }

    #[test]
    #[ignore = "asks Better Lyrics for real"]
    fn better_lyrics_still_answers() {
        still_answers("better", &Mutex::new(Some(Instant::now() + REST)));
    }

    fn still_answers(name: &str, resting: &Mutex<Option<Instant>>) {
        let file = std::env::temp_dir().join(format!("suzu-{name}-{}.json", std::process::id()));
        let sources = Sources::new(std::path::PathBuf::new());
        let lines = ["밤이 천천히 내려와", "Hold me close tonight", "", "밤이 천천히 내려와", "桜の下で待っている"].map(String::from);
        let found = super::translate(&sources, &file, &lines, "pt", resting).unwrap();
        println!("{found:?}");
        assert!(found[0].contains("noite") && found[1].contains("noite") && found[2].is_empty() && found[3] == found[0] && found[4].contains("cerejeira"));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn languages_as_google_names_them() {
        assert_eq!(["pt-BR", "pt-PT", "en-US", "zh-TW", "zh-CN", "nb-NO", ""].map(google_name), ["pt", "pt-PT", "en", "zh-TW", "zh-CN", "no", "en"]);
        assert!(!LANGUAGE.is_empty());
        assert_eq!((LANGUAGES[place("ko")].1, place(""), place("../other")), ("Korean", 0, 0));
    }
}
