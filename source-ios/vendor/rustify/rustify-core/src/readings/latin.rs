//! Japanese kana, Korean and Chinese in Latin letters.
use flate2::read::ZlibDecoder;
use std::io::Read;

const SYLLABLES: [(&str, &str); 136] = [
    ("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お"),
    ("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ"),
    ("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご"),
    ("sa", "さ"), ("shi", "し"), ("su", "す"), ("se", "せ"), ("so", "そ"),
    ("za", "ざ"), ("ji", "じ"), ("zu", "ず"), ("ze", "ぜ"), ("zo", "ぞ"),
    ("ta", "た"), ("chi", "ち"), ("tsu", "つ"), ("te", "て"), ("to", "と"),
    ("da", "だ"), ("ji", "ぢ"), ("zu", "づ"), ("de", "で"), ("do", "ど"),
    ("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の"),
    ("ha", "は"), ("hi", "ひ"), ("fu", "ふ"), ("he", "へ"), ("ho", "ほ"),
    ("ba", "ば"), ("bi", "び"), ("bu", "ぶ"), ("be", "べ"), ("bo", "ぼ"),
    ("pa", "ぱ"), ("pi", "ぴ"), ("pu", "ぷ"), ("pe", "ぺ"), ("po", "ぽ"),
    ("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も"),
    ("ya", "や"), ("yu", "ゆ"), ("yo", "よ"),
    ("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ"),
    ("wa", "わ"), ("i", "ゐ"), ("e", "ゑ"), ("o", "を"), ("vu", "ゔ"),
    ("a", "ぁ"), ("i", "ぃ"), ("u", "ぅ"), ("e", "ぇ"), ("o", "ぉ"), ("ya", "ゃ"), ("yu", "ゅ"), ("yo", "ょ"),
    ("kya", "きゃ"), ("kyu", "きゅ"), ("kyo", "きょ"), ("gya", "ぎゃ"), ("gyu", "ぎゅ"), ("gyo", "ぎょ"),
    ("sha", "しゃ"), ("shu", "しゅ"), ("she", "しぇ"), ("sho", "しょ"), ("ja", "じゃ"), ("ju", "じゅ"), ("je", "じぇ"), ("jo", "じょ"),
    ("cha", "ちゃ"), ("chu", "ちゅ"), ("che", "ちぇ"), ("cho", "ちょ"), ("nya", "にゃ"), ("nyu", "にゅ"), ("nyo", "にょ"),
    ("hya", "ひゃ"), ("hyu", "ひゅ"), ("hyo", "ひょ"), ("bya", "びゃ"), ("byu", "びゅ"), ("byo", "びょ"),
    ("pya", "ぴゃ"), ("pyu", "ぴゅ"), ("pyo", "ぴょ"), ("mya", "みゃ"), ("myu", "みゅ"), ("myo", "みょ"),
    ("rya", "りゃ"), ("ryu", "りゅ"), ("ryo", "りょ"), ("fa", "ふぁ"), ("fi", "ふぃ"), ("fe", "ふぇ"), ("fo", "ふぉ"),
    ("ti", "てぃ"), ("di", "でぃ"), ("dyu", "でゅ"), ("tu", "とぅ"), ("du", "どぅ"), ("wi", "うぃ"), ("we", "うぇ"), ("wo", "うぉ"),
    ("va", "ゔぁ"), ("vi", "ゔぃ"), ("ve", "ゔぇ"), ("vo", "ゔぉ"), ("tsa", "つぁ"), ("tse", "つぇ"), ("tso", "つぉ"),
];

/// The hiragana of a katakana, other letters stay.
pub fn hiragana(c: char) -> char {
    if matches!(c, 'ァ'..='ヴ') { char::from_u32(c as u32 - 0x60).unwrap_or(c) } else { c }
}
/// Signs of East Asian text as the ones that go with Latin letters.
fn sign(c: char) -> char {
    match c {
        '、' | '，' => ',',
        '。' | '．' => '.',
        '「' | '」' | '『' | '』' => '"',
        '\u{3000}' => ' ',
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    }
}
/// Hiragana in Latin letters. What is something else stays.
pub fn kana(text: &str) -> String {
    let mut out = String::new();
    let mut double = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let two = rest.char_indices().nth(1).map_or(rest.len(), |(i, c)| i + c.len_utf8());
        let found = [two, c.len_utf8()].into_iter().find_map(|n| SYLLABLES.iter().find(|s| s.1 == &rest[..n]).map(|s| (s.0, n)));
        let Some((roman, n)) = found else {
            match c {
                'っ' => double = true,
                'ー' => out.extend(out.chars().last().filter(|c| "aiueo".contains(*c))),
                'ん' => {
                    out.push('n');
                    let next = rest.chars().nth(1).unwrap_or(' ');
                    if "あいうえおやゆよ".contains(next) {
                        out.push('\'')
                    }
                }
                c => out.push(sign(c)),
            }
            rest = &rest[c.len_utf8()..];
            continue;
        };
        if std::mem::take(&mut double) && !roman.starts_with(['a', 'i', 'u', 'e', 'o']) {
            out.push_str(if roman.starts_with("ch") { "t" } else { &roman[..1] })
        }
        out.push_str(roman);
        rest = &rest[n..]
    }
    out
}

/// Korean by the Revised Romanization, written as it is spoken.
pub fn korean(text: &str) -> String {
    const FIRST: [&str; 19] = ["g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p", "h"];
    const VOWEL: [&str; 21] = ["a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we", "wi", "yu", "eu", "ui", "i"];
    /// At the end of a syllable, and what stays and goes over to the next one when that begins with a vowel.
    const LAST: [(&str, &str, &str); 28] = [
        ("", "", ""), ("k", "", "g"), ("k", "", "kk"), ("k", "k", "s"), ("n", "", "n"), ("n", "n", "j"), ("n", "", "n"), ("t", "", "d"),
        ("l", "", "r"), ("k", "l", "g"), ("m", "l", "m"), ("l", "l", "b"), ("l", "l", "s"), ("l", "l", "t"), ("p", "l", "p"), ("l", "", "r"),
        ("m", "", "m"), ("p", "", "b"), ("p", "p", "s"), ("t", "", "s"), ("t", "", "ss"), ("ng", "ng", ""), ("t", "", "j"), ("t", "", "ch"),
        ("k", "", "k"), ("t", "", "t"), ("p", "", "p"), ("", "", ""),
    ];
    let parts = |c: char| {
        let n = (c as u32).checked_sub(0xac00).filter(|n| *n < 11172)? as usize;
        Some((n / 588, n % 588 / 28, n % 28))
    };
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    // The first sound of the next syllable, where the one before changed it.
    let mut begin: Option<&str> = None;
    while let Some(c) = chars.next() {
        let Some((first, vowel, last)) = parts(c) else {
            out.push(sign(c));
            begin = None;
            continue;
        };
        out.push_str(begin.take().unwrap_or(FIRST[first]));
        out.push_str(VOWEL[vowel]);
        let (end, stays, goes) = LAST[last];
        let Some((next, sound, _)) = chars.peek().and_then(|c| parts(*c)) else {
            out.push_str(end);
            continue;
        };
        // ㅎ is lost before a vowel, and makes ㄱ, ㄷ and ㅈ stronger.
        let breath = matches!(last, 6 | 15 | 27);
        let (end, start) = match (end, FIRST[next]) {
            (_, "") if (last == 7 || last == 25) && sound == 20 => ("", if last == 7 { "j" } else { "ch" }),
            (_, "") => (stays, goes),
            (e, "g") if breath => (e, "k"),
            (e, "d") if breath => (e, "t"),
            (e, "j") if breath => (e, "ch"),
            (_, "s") if last == 27 => ("", "ss"),
            (_, "n") if last == 27 => ("n", "n"),
            ("n", "r") | ("l", "r") | ("l", "n") => ("l", "l"),
            ("k", "h") => ("", "k"),
            ("p", "h") => ("", "p"),
            ("t", "h") => ("", if last == 22 { "ch" } else { "t" }),
            ("k", s @ ("n" | "m")) => ("ng", s),
            ("t", s @ ("n" | "m")) => ("n", s),
            ("p", s @ ("n" | "m")) => ("m", s),
            ("k" | "ng", "r") => ("ng", "n"),
            ("p" | "m", "r") => ("m", "n"),
            ("t", "r") => ("n", "n"),
            (e, s) => (e, s),
        };
        out.push_str(end);
        begin = Some(start)
    }
    out
}

/// Most common sounds of Chinese characters, from the first one Unicode has.
pub struct Pinyin(Vec<u8>, Vec<String>);
impl Pinyin {
    const FROM: u32 = 0x4e00;
    const COUNT: usize = 0x5200;
    pub fn open() -> Option<Self> {
        let mut data = Vec::new();
        ZlibDecoder::new(&include_bytes!("data/chinese.bin")[..]).read_to_end(&mut data).ok()?;
        let sounds = std::str::from_utf8(data.get(2 * Self::COUNT..)?).ok()?.split(' ').map(String::from).collect();
        Some(Self(data, sounds))
    }
    fn sound(&self, c: char) -> Option<&str> {
        let n = (c as u32).checked_sub(Self::FROM).map(|n| n as usize).filter(|n| *n < Self::COUNT)?;
        self.1.get(u16::from_le_bytes([self.0[n], self.0[Self::COUNT + n]]) as usize).map(String::as_str).filter(|s| !s.is_empty())
    }
    pub fn read(&self, text: &str) -> String {
        let mut out = String::new();
        let mut before = false;
        for c in text.chars() {
            let sound = self.sound(c);
            if sound.is_some() && out.ends_with(|c: char| c.is_alphanumeric() || ",.!?;:".contains(c)) || before && c.is_alphanumeric() && sound.is_none() {
                out.push(' ')
            }
            match sound {
                Some(s) => out.push_str(s),
                None => out.push(sign(c)),
            }
            before = sound.is_some()
        }
        out
    }
}
