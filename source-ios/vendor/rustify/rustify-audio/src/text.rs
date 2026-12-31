//! Text of unknown encoding, as found in old tags and lyric files.

/// 0x80 to 0xBF of Windows-1251. The letters from А to я follow in order.
const CYRILLIC: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{98}™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕї";
/// 0x80 to 0x9F of Windows-1252. The rest is Latin-1.
const WESTERN: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";

/// Reads UTF-8, UTF-16 with a byte order mark, Windows-1251 or Windows-1252.
pub fn decode(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.trim_start_matches('\u{feff}').to_owned();
    }
    let wide = |unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ if is_cyrillic(bytes) => bytes.iter().map(|&b| cyrillic(b)).collect(),
        _ => bytes.iter().map(|&b| western(b)).collect(),
    }
}

/// Tags that say Latin-1 and hold Windows-1251, which many Russian and Ukrainian files do.
/// They are judged together, as a single short one says too little.
pub(crate) fn repair(fields: &mut [&mut String]) {
    let mut bytes = Vec::new();
    for c in fields.iter().flat_map(|f| f.chars().chain([' '])) {
        let Ok(b) = u8::try_from(c) else { return };
        bytes.push(b);
    }
    if is_cyrillic(&bytes) {
        for field in fields {
            **field = field.chars().filter_map(|c| u8::try_from(c).ok()).map(cyrillic).collect();
        }
    }
}

fn cyrillic(b: u8) -> char {
    match b {
        0..=0x7f => b as char,
        0x80..=0xbf => CYRILLIC.chars().nth(b as usize - 0x80).unwrap_or('\u{fffd}'),
        _ => char::from_u32('А' as u32 + b as u32 - 0xc0).unwrap_or('\u{fffd}'),
    }
}

fn western(b: u8) -> char {
    match b {
        0x80..=0x9f => WESTERN.chars().nth(b as usize - 0x80).unwrap_or('\u{fffd}'),
        _ => b as char,
    }
}

/// Western languages have an accent here and there between plain letters. Cyrillic words
/// have no plain letter at all.
fn is_cyrillic(bytes: &[u8]) -> bool {
    // Besides А to я those of Ukrainian, Belarusian and Ё.
    let high = |b: u8| b >= 0xc0 || matches!(b, 0xa1 | 0xa2 | 0xa5 | 0xa8 | 0xaa | 0xaf | 0xb2..=0xb4 | 0xb8 | 0xba | 0xbf);
    let (mut whole, mut mixed) = (0, 0);
    for word in bytes.split(|&b| !b.is_ascii_alphabetic() && !high(b)) {
        let count = word.iter().filter(|&&b| high(b)).count();
        if count < word.len() {
            mixed += count
        } else if count > 1 {
            whole += count
        }
    }
    whole > mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_1251(text: &str) -> Vec<u8> {
        text.chars().map(|c| (0..=255).find(|&b| cyrillic(b) == c).unwrap()).collect()
    }

    #[test]
    fn unicode_is_kept() {
        assert_eq!(decode("Кино, Édith, 椎名林檎".as_bytes()), "Кино, Édith, 椎名林檎");
        assert_eq!(decode("\u{feff}Кино".as_bytes()), "Кино");
        let units = "Кино".encode_utf16();
        assert_eq!(decode(&[0xff, 0xfe].into_iter().chain(units.clone().flat_map(u16::to_le_bytes)).collect::<Vec<_>>()), "Кино");
        assert_eq!(decode(&[0xfe, 0xff].into_iter().chain(units.flat_map(u16::to_be_bytes)).collect::<Vec<_>>()), "Кино");
    }

    #[test]
    fn windows_1251_is_recognised() {
        assert_eq!(decode(b"\xc3\xf0\xf3\xef\xef\xe0 \xea\xf0\xee\xe2\xe8"), "Группа крови");
        for text in ["[00:12.50]Я хочу быть с тобой", "Океан Ельзи - Обійми, її ґанок є", "Ляпис Трубецкой feat. DJ Ёж"] {
            assert_eq!(decode(&windows_1251(text)), text);
        }
    }

    #[test]
    fn western_text_does_not_become_cyrillic() {
        assert_eq!(decode(b"\xc9t\xe9 \xe0 la plage, d\xe9j\xe0 vu"), "Été à la plage, déjà vu");
        assert_eq!(decode(b"Bj\xf6rk \x96 J\xf3ga"), "Björk – Jóga");
        assert_eq!(decode(b"don\x92t"), "don’t");
    }

    #[test]
    fn mislabelled_tags_are_repaired_together() {
        let latin = |text: &str| windows_1251(text).into_iter().map(char::from).collect::<String>();
        let (mut title, mut artist) = (latin("Я"), latin("Кино"));
        repair(&mut [&mut title, &mut artist]);
        assert_eq!((title.as_str(), artist.as_str()), ("Я", "Кино"));

        let (mut title, mut artist) = ("Déjà vu".to_string(), "Beyoncé".to_string());
        repair(&mut [&mut title, &mut artist]);
        assert_eq!((title.as_str(), artist.as_str()), ("Déjà vu", "Beyoncé"));

        let (mut title, mut artist) = ("Группа крови".to_string(), "Кино".to_string());
        repair(&mut [&mut title, &mut artist]);
        assert_eq!((title.as_str(), artist.as_str()), ("Группа крови", "Кино"));
    }
}
