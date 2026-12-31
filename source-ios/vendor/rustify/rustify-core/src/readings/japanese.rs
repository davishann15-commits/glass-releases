//! Finds the most likely words of a Japanese text and how they are read.
use super::{kanji, latin::hiragana, Ruby};
use flate2::read::ZlibDecoder;
use std::io::Read;

/// The costs in the file are divided by this.
const STEP: i32 = 64;
/// Follows the word before it without a space in Latin letters.
const JOINS: u8 = 1;
/// The same for short forms such as てる, but not for いる.
const JOINS_SHORT: u8 = 2;
/// The word after it follows without a space.
const OPENS: u8 = 4;
/// Letters after which a line is cut, so that no line takes long.
const LONGEST: usize = 300;

/// IPADIC. The words are sorted, `at` and `reading_at` say where each one begins.
pub struct Dictionary {
    contexts: usize,
    spacing: Vec<u8>,
    /// Cost of a word of one context after a word of another.
    matrix: Vec<u8>,
    text: Vec<u8>,
    at: Vec<u32>,
    context: Vec<u16>,
    cost: Vec<i16>,
    /// Kana at the end of the word that are read as they are written.
    cut: Vec<u8>,
    readings: Vec<u8>,
    reading_at: Vec<u32>,
}
pub struct Token {
    pub start: usize,
    pub end: usize,
    /// Kana, where the word has kanji and is known.
    pub reading: Option<String>,
    joins: bool,
    opens: bool,
}
struct Node {
    start: usize,
    context: usize,
    cost: i32,
    before: usize,
    word: Option<usize>,
}

impl Dictionary {
    pub fn open() -> Option<Self> {
        let mut data = Vec::with_capacity(5 << 20);
        ZlibDecoder::new(&include_bytes!("data/japanese.bin")[..]).read_to_end(&mut data).ok()?;
        let mut rest = &data[..];
        let mut part = || {
            let (size, tail) = rest.split_first_chunk::<4>()?;
            let (part, tail) = tail.split_at_checked(u32::from_le_bytes(*size) as usize)?;
            rest = tail;
            Some(part)
        };
        let (spacing, matrix) = (part()?.to_vec(), part()?.to_vec());
        let (same, ends, mut tails) = (part()?, part()?, part()?);
        let (context, high) = (part()?, part()?);
        let context = context.iter().zip(high).map(|(a, b)| u16::from_le_bytes([*a, *b])).collect();
        let (cost, high) = (part()?, part()?);
        let cost = cost.iter().zip(high).map(|(a, b)| i16::from_le_bytes([*a, *b])).collect();
        let (cut, readings) = (part()?.to_vec(), part()?.to_vec());
        let (mut text, mut at, mut last) = (Vec::with_capacity(3 << 20), Vec::with_capacity(same.len() + 1), 0);
        for (same, end) in same.iter().zip(ends) {
            let from = text.len();
            text.extend_from_within(last..last + *same as usize);
            let (tail, next) = tails.split_at_checked(*end as usize)?;
            text.extend_from_slice(tail);
            (tails, last) = (next, from);
            at.push(from as u32)
        }
        at.push(text.len() as u32);
        let mut reading_at = vec![0];
        reading_at.extend(readings.iter().enumerate().filter(|b| *b.1 == 0).map(|b| b.0 as u32 + 1));
        Some(Self { contexts: spacing.len(), spacing, matrix, text, at, context, cost, cut, readings, reading_at })
    }
    fn word(&self, n: usize) -> &[u8] {
        &self.text[self.at[n] as usize..self.at[n + 1] as usize]
    }
    fn reading(&self, n: usize) -> Option<String> {
        let own = &self.readings[self.reading_at[n] as usize..self.reading_at[n + 1] as usize - 1];
        if own.is_empty() {
            return None;
        }
        let word = std::str::from_utf8(self.word(n)).ok()?;
        let kana = own.iter().map(|b| if *b == 0x57 { 'ー' } else { char::from_u32(0x3040 + *b as u32).unwrap_or('ー') });
        Some(kana.chain(word.chars().skip(word.chars().count() - self.cut[n] as usize)).collect())
    }
    /// Words that `text` begins with: which, and how long they are.
    fn beginnings(&self, text: &str) -> Vec<(usize, usize)> {
        let (mut from, mut to) = (0, self.context.len());
        let mut out = Vec::new();
        for (i, c) in text.char_indices() {
            let end = i + c.len_utf8();
            let start = &text.as_bytes()[..end];
            let part = |from: usize, to: usize, before: &dyn Fn(&[u8]) -> bool| {
                let (mut a, mut b) = (from, to);
                while a < b {
                    let mid = (a + b) / 2;
                    if before(self.word(mid)) { a = mid + 1 } else { b = mid }
                }
                a
            };
            from = part(from, to, &|w| w < start);
            to = part(from, to, &|w| w.starts_with(start));
            if from == to {
                break;
            }
            out.extend((from..to).take_while(|n| self.word(*n).len() == end).map(|n| (n, end)))
        }
        out
    }
    /// The words of `line` that fit together best.
    pub fn split(&self, line: &str) -> Vec<Token> {
        let line = &line[..line.char_indices().nth(LONGEST).map_or(line.len(), |c| c.0)];
        let mut nodes = vec![Node { start: 0, context: 0, cost: 0, before: 0, word: None }];
        // Nodes that end at a byte.
        let mut ends: Vec<Vec<usize>> = vec![Vec::new(); line.len() + 1];
        ends[0].push(0);
        for (at, c) in line.char_indices() {
            if ends[at].is_empty() {
                continue;
            }
            let rest = &line[at..];
            let mut found: Vec<(usize, usize, i32, Option<usize>)> = self
                .beginnings(rest)
                .into_iter()
                .map(|(n, end)| (end, self.context[n] as usize, self.cost[n] as i32, Some(n)))
                .collect();
            unknown(rest, c, &mut found);
            for (end, context, cost, word) in found {
                let after = |n: &usize| {
                    let n = &nodes[*n];
                    n.cost + (self.matrix[n.context * self.contexts + context] as i8) as i32
                };
                let Some((before, cost_before)) = ends[at].iter().map(|n| (*n, after(n))).min_by_key(|x| x.1) else { continue };
                nodes.push(Node { start: at, context, cost: cost_before + cost, before, word });
                ends[at + end].push(nodes.len() - 1)
            }
        }
        let close = |n: &usize| nodes[*n].cost + (self.matrix[nodes[*n].context * self.contexts] as i8) as i32;
        let mut out = Vec::new();
        let mut end = line.len();
        let mut at = ends[end].iter().copied().min_by_key(close).unwrap_or(0);
        while at != 0 {
            let n = &nodes[at];
            let spacing = self.spacing[n.context];
            let short = spacing == JOINS_SHORT && line[n.start..].starts_with(['て', 'で', 'ち', 'じ', 'と', 'ど']);
            out.push(Token { start: n.start, end, reading: n.word.and_then(|w| self.reading(w)), joins: spacing == JOINS || short, opens: spacing == OPENS });
            (end, at) = (n.start, n.before)
        }
        out.reverse();
        out
    }
}

/// Words that are in no dictionary, with their context and cost in IPADIC.
fn unknown(text: &str, first: char, found: &mut Vec<(usize, usize, i32, Option<usize>)>) {
    #[derive(PartialEq)]
    enum Kind {
        Kanji,
        Hiragana,
        Katakana,
        Digit,
        Letter,
        Space,
        Sign,
    }
    let kind = |c: char| match c {
        _ if kanji(c) => Kind::Kanji,
        'ぁ'..='ゟ' => Kind::Hiragana,
        'ァ'..='ヿ' | 'ｦ'..='ﾟ' => Kind::Katakana,
        c if c.is_numeric() => Kind::Digit,
        c if c.is_alphabetic() => Kind::Letter,
        c if c.is_whitespace() => Kind::Space,
        _ => Kind::Sign,
    };
    let own = kind(first);
    let all = text.char_indices().find(|c| kind(c.1) != own).map_or(text.len(), |c| c.0);
    let (context, cost) = match own {
        Kind::Kanji => (1285, 11426),
        Kind::Hiragana => (1285, 13069),
        Kind::Katakana => (1285, 9461),
        Kind::Digit => (1295, 27386),
        Kind::Letter => (1285, 13398),
        Kind::Space => (9, 8903),
        Kind::Sign => (5, 4769),
    };
    if !found.is_empty() && own != Kind::Katakana {
        return;
    }
    let mut ends = vec![first.len_utf8()];
    if matches!(own, Kind::Kanji | Kind::Hiragana | Kind::Katakana) {
        ends.extend(text.char_indices().nth(1).filter(|c| c.0 < all).map(|c| c.0 + c.1.len_utf8()))
    }
    if !matches!(own, Kind::Kanji | Kind::Sign) {
        ends.push(all)
    }
    ends.dedup();
    found.extend(ends.into_iter().map(|end| (end, context, cost / STEP, None)))
}

/// Shares out the reading of a word among its kanji. The kana between them say where it is cut.
fn shares(parts: &[(usize, usize, bool)], word: &str, reading: &[char]) -> Option<Vec<Ruby>> {
    let Some(&(start, end, is_kanji)) = parts.first() else { return reading.is_empty().then(Vec::new) };
    let own = &word[start..end];
    if !is_kanji {
        let kana: Vec<char> = own.chars().map(hiragana).collect();
        return shares(&parts[1..], word, reading.strip_prefix(&kana[..])?);
    }
    let count = own.chars().count();
    // Hardly a kanji has no kana of its own, so that is the last resort.
    (count..=reading.len()).chain(1..count.min(reading.len() + 1)).find_map(|n| {
        let mut rest = shares(&parts[1..], word, &reading[n..])?;
        rest.insert(0, Ruby { start, end, text: reading[..n].iter().collect() });
        Some(rest)
    })
}
/// Kana over the kanji of the line.
pub fn furigana(line: &str, tokens: &[Token]) -> Vec<Ruby> {
    let mut out = Vec::new();
    for t in tokens {
        let word = &line[t.start..t.end];
        let Some(reading) = &t.reading else { continue };
        let mut parts: Vec<(usize, usize, bool)> = Vec::new();
        for (at, c) in word.char_indices() {
            match parts.last_mut() {
                Some(p) if p.2 == kanji(c) => p.1 = at + c.len_utf8(),
                _ => parts.push((at, at + c.len_utf8(), kanji(c))),
            }
        }
        let reading: Vec<char> = reading.chars().collect();
        let found = shares(&parts, word, &reading).unwrap_or_default();
        out.extend(found.into_iter().map(|r| Ruby { start: t.start + r.start, end: t.start + r.end, text: r.text }))
    }
    out
}
/// The line in Latin letters.
pub fn romaji(line: &str, tokens: &[Token]) -> String {
    // These end with は or へ, which are read in another way as particles.
    const TOPICS: [&str; 10] = ["は", "では", "には", "とは", "ては", "または", "あるいは", "それでは", "こんにちは", "こんばんは"];
    let mut kana = String::new();
    let mut open = true;
    for t in tokens {
        let word = &line[t.start..t.end];
        let mut read = t.reading.clone().unwrap_or_else(|| word.chars().map(hiragana).collect());
        if word == "へ" {
            read = "え".into()
        } else if TOPICS.contains(&word) {
            read.pop();
            read.push('わ')
        }
        let sign = !word.starts_with(char::is_alphanumeric) && !word.starts_with('ー');
        let opening = word.ends_with(['「', '『', '（', '(', '"', '“']);
        if !(open || t.joins || sign && !opening || kana.ends_with(['っ', ' '])) {
            kana.push(' ')
        }
        open = t.opens || opening;
        kana.push_str(&read)
    }
    super::latin::kana(&kana)
}
