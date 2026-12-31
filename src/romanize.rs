//! Lyrics in Latin letters, made on this computer. Korean follows the Revised Romanization, as it
//! is sung. Japanese is read by Windows' own dictionary, and the rest goes through Windows' ICU.

/// One line for each line of the lyrics, empty where it is already in Latin letters. Nothing at
/// all if no line needs it. `ready` are the lines that came with the lyrics. They know how each
/// kanji is sung, but split Korean at every syllable, so Korean is always done here.
pub fn romanize(lines: &[String], ready: &[String]) -> Vec<String> {
    let japanese = lines.iter().any(|l| l.chars().any(is_kana));
    let mut converter = system::Converter::new();
    let all: Vec<String> = lines.iter().enumerate().map(|(i, line)| {
        if !line.chars().any(|c| is_kana(c) || is_han(c) || is_hangul(c) || is_other(c)) {
            return String::new();
        }
        if let Some(ready) = ready.get(i).filter(|r| !r.is_empty() && !line.chars().any(is_hangul)) {
            return ready.clone();
        }
        let line = korean(line);
        let line = if japanese { converter.japanese(&line) } else { converter.latin(&line) };
        line.split_whitespace().collect::<Vec<_>>().join(" ")
    }).collect();
    if all.iter().all(String::is_empty) { vec![] } else { all }
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{309F}' | '\u{30A1}'..='\u{30FF}')
}

fn is_han(c: char) -> bool {
    matches!(c, '々' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}')
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{AC00}'..='\u{D7A3}')
}

/// Greek and Cyrillic. Alphabets that leave vowels out, like Arabic, would come out wrong.
fn is_other(c: char) -> bool {
    matches!(c, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{04FF}')
}

const FIRST: [&str; 19] = ["g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p", "h"];
const VOWEL: [&str; 21] = ["a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we", "wi", "yu", "eu", "ui", "i"];
/// Each closing sound: alone or before a consonant, and what it leaves and what moves on before a vowel.
const LAST: [(&str, &str, &str); 28] = [
    ("", "", ""), ("k", "", "g"), ("k", "", "kk"), ("k", "k", "s"), ("n", "", "n"), ("n", "n", "j"), ("n", "", "n"), ("t", "", "d"),
    ("l", "", "r"), ("k", "l", "g"), ("m", "l", "m"), ("l", "l", "b"), ("l", "l", "s"), ("l", "l", "t"), ("p", "l", "p"), ("l", "", "r"),
    ("m", "", "m"), ("p", "", "b"), ("p", "p", "s"), ("t", "", "s"), ("t", "", "ss"), ("ng", "ng", ""), ("t", "", "j"), ("t", "", "ch"),
    ("k", "", "k"), ("t", "", "t"), ("p", "", "p"), ("", "", ""),
];

/// Only the Korean letters change.
fn korean(text: &str) -> String {
    let parts = |c: char| is_hangul(c).then(|| {
        let n = (c as usize) - 0xAC00;
        (n / 588, n / 28 % 21, n % 28)
    });
    let letters: Vec<char> = text.chars().collect();
    let mut out = String::new();
    // What the syllable before passes on to this one, in place of its own first sound.
    let mut opening: Option<&str> = None;
    for (i, c) in letters.iter().enumerate() {
        let Some((first, vowel, last)) = parts(*c) else {
            out.push(*c);
            continue;
        };
        out += opening.take().unwrap_or(FIRST[first]);
        out += VOWEL[vowel];
        let (alone, stays, moves) = LAST[last];
        let Some((next, next_vowel, _)) = letters.get(i + 1).and_then(|c| parts(*c)) else {
            out += alone;
            continue;
        };
        // ㅎ at the end, alone or in a pair, only shows in the sound that follows.
        let breath = matches!(last, 6 | 15 | 27);
        let (closing, start) = match (alone, FIRST[next]) {
            _ if last == 0 => ("", None),
            (_, "") if matches!(last, 7 | 25) && next_vowel == 20 => ("", Some(if last == 7 { "j" } else { "ch" })),
            (_, "") => (stays, Some(moves)),
            (_, "g") if breath => (alone, Some("k")),
            (_, "d") if breath => (alone, Some("t")),
            (_, "j") if breath => (alone, Some("ch")),
            ("k", "h") => ("", Some("k")),
            ("p", "h") => ("", Some("p")),
            ("t", "h") => ("", Some(if last == 22 { "ch" } else { "t" })),
            ("k", "n" | "m") => ("ng", None),
            ("t", "n" | "m") => ("n", None),
            ("p", "n" | "m") => ("m", None),
            ("n" | "l", "r") | ("l", "n") => ("l", Some("l")),
            ("k", "r") => ("ng", Some("n")),
            ("p", "r") => ("m", Some("n")),
            ("t", "r") => ("n", Some("n")),
            ("m" | "ng", "r") => (alone, Some("n")),
            _ => (alone, None),
        };
        out += closing;
        opening = start;
    }
    out
}

#[cfg(windows)]
mod system {
    use windows::{
        Globalization::JapanesePhoneticAnalyzer,
        Win32::{
            Globalization::{U_ZERO_ERROR, UTRANS_FORWARD, utrans_close, utrans_openU, utrans_transUChars},
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        },
        core::HSTRING,
    };

    /// Longer than this, the Japanese dictionary gives nothing back.
    const LONGEST: usize = 90;

    pub struct Converter {
        rules: *mut *mut core::ffi::c_void,
        /// The Japanese dictionary asks for it.
        apartment: bool,
    }

    impl Converter {
        pub fn new() -> Self {
            let id: Vec<u16> = "Any-Latin".encode_utf16().collect();
            let mut error = U_ZERO_ERROR;
            // SAFETY: `id` outlives the call and its length goes along. A failure gives a null pointer.
            unsafe {
                let apartment = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                let rules = utrans_openU(id.as_ptr(), id.len() as i32, UTRANS_FORWARD, std::ptr::null(), 0, std::ptr::null_mut(), &mut error);
                Self { rules: if error.0 > 0 { std::ptr::null_mut() } else { rules }, apartment }
            }
        }

        /// The same text if Windows cannot do it.
        pub fn latin(&mut self, text: &str) -> String {
            let mut letters: Vec<u16> = text.encode_utf16().collect();
            let mut length = letters.len() as i32;
            // One letter gives six at most.
            letters.resize(letters.len() * 8 + 16, 0);
            let (mut limit, mut error) = (length, U_ZERO_ERROR);
            if self.rules.is_null() {
                return text.into();
            }
            // SAFETY: `rules` is open, and the buffer's real size goes along, so ICU stops at its end.
            unsafe { utrans_transUChars(self.rules.cast(), letters.as_mut_ptr(), &mut length, letters.len() as i32, 0, &mut limit, &mut error) };
            if error.0 > 0 { text.into() } else { String::from_utf16_lossy(&letters[..(length.max(0) as usize).min(letters.len())]) }
        }

        /// Empty if there is kanji and Windows came without the Japanese dictionary, which is an
        /// optional download: ICU alone would read it in Chinese.
        pub fn japanese(&mut self, text: &str) -> String {
            let (mut out, mut run) = (String::new(), String::new());
            for c in text.chars().chain(['\0']) {
                if (super::is_kana(c) || super::is_han(c)) && run.chars().count() < LONGEST {
                    run.push(c);
                    continue;
                }
                if !run.is_empty() {
                    let Some(read) = self.read(&run) else { return String::new() };
                    out += &format!(" {read} ");
                    run.clear();
                }
                if super::is_kana(c) || super::is_han(c) { run.push(c) } else if c != '\0' { out.push(c) }
            }
            self.latin(&out)
        }

        /// How it is said, in kana, with a space between the words.
        fn read(&self, text: &str) -> Option<String> {
            let words = || -> windows::core::Result<Vec<String>> {
                JapanesePhoneticAnalyzer::GetWords(&HSTRING::from(text))?.into_iter().map(|w| Ok(w.YomiText()?.to_string())).collect()
            };
            match words() {
                Ok(words) if !words.is_empty() => Some(words.join(" ")),
                _ => (!text.chars().any(super::is_han)).then(|| text.into()),
            }
        }
    }

    impl Drop for Converter {
        fn drop(&mut self) {
            // SAFETY: closes only what `new` opened, on the same thread.
            unsafe {
                if !self.rules.is_null() {
                    utrans_close(self.rules);
                }
                if self.apartment {
                    CoUninitialize();
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod system {
    pub struct Converter;

    impl Converter {
        pub fn new() -> Self { Self }
        pub fn latin(&mut self, text: &str) -> String { text.into() }
        pub fn japanese(&mut self, text: &str) -> String { text.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_as_it_is_sung() {
        for (text, latin) in [
            ("밤이 천천히 내려와", "bami cheoncheonhi naeryeowa"), ("우산 하나, 두 사람", "usan hana, du saram"),
            ("좋아 못해", "joa motae"), ("없어", "eopseo"), ("괜찮아", "gwaenchana"), ("한국말", "hangungmal"), ("신라", "silla"),
            ("같이", "gachi"), ("좋다", "jota"), ("입니다", "imnida"), ("사랑해 baby", "saranghae baby"), ("음악", "eumak"),
        ] {
            assert_eq!(korean(text), latin, "{text}");
        }
    }

    #[test]
    fn only_the_lines_that_need_it() {
        let lines = |l: &[&str]| l.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(romanize(&lines(&["Só em português", "", "é ♪"]), &[]).is_empty());
        assert_eq!(romanize(&lines(&["Rain", "비가 와"]), &[]), ["", "biga wa"]);
        assert_eq!(romanize(&lines(&["Rain", "君となら", "비가 와"]), &lines(&["Rain", "kimi to nara", "bi ga wa"])), ["", "kimi to nara", "biga wa"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_reads_the_rest() {
        let of = |text: &str| romanize(&[text.to_string()], &[]).join("").to_lowercase();
        assert_eq!(of("さくら"), "sakura");
        // Only with the Japanese dictionary, and never read in Chinese.
        assert!(["", "sakura no shita de", "sakura no moto de"].contains(&of("桜の下で").as_str()), "{}", of("桜の下で"));
        assert!(of("Катюша").starts_with("kat"), "{}", of("Катюша"));
        assert!(of("月亮").contains("yu"), "{}", of("月亮"));
    }
}
