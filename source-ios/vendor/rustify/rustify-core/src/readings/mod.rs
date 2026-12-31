//! How lyrics are read: kana over Japanese kanji, and Latin letters for Japanese, Korean and
//! Chinese. All of it is worked out here, the lyrics are sent nowhere.
mod japanese;
mod latin;

/// Kana over a part of a line, by its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ruby {
    pub start: usize,
    pub end: usize,
    pub text: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineReading {
    pub ruby: Vec<Ruby>,
    /// The line in Latin letters, where it is not written in them.
    pub roman: String,
}

fn kanji(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '々' | '〆' | 'ヶ')
}
fn kana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヺ') && !kanji(c)
}
fn hangul(c: char) -> bool {
    matches!(c, '가'..='힣')
}
/// Whether there is something to write over the words, and something to write in Latin letters.
pub fn wanted<'a>(lines: impl Iterator<Item = &'a str> + Clone) -> (bool, bool) {
    let any = |of: fn(char) -> bool| lines.clone().any(|l| l.contains(of));
    let (kanji, kana) = (any(kanji), any(kana));
    (kanji && kana, kanji || kana || any(hangul))
}
/// Reads every line. This takes a moment, so it belongs on a thread of its own.
pub fn read(lines: &[String]) -> Vec<LineReading> {
    // Kanji alone may be Chinese, the lines around them tell.
    let japanese = lines.iter().any(|l| l.contains(kana)).then(japanese::Dictionary::open).flatten();
    let pinyin = (japanese.is_none() && lines.iter().any(|l| l.contains(kanji))).then(latin::Pinyin::open).flatten();
    let line = |l: &String| {
        if l.contains(hangul) {
            LineReading { roman: latin::korean(l), ..Default::default() }
        } else if let (Some(d), true) = (&japanese, l.contains(|c| kana(c) || kanji(c))) {
            let tokens = d.split(l);
            LineReading { ruby: japanese::furigana(l, &tokens), roman: japanese::romaji(l, &tokens) }
        } else if let (Some(p), true) = (&pinyin, l.contains(kanji)) {
            LineReading { roman: p.read(l), ..Default::default() }
        } else {
            LineReading::default()
        }
    };
    lines.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(lines: &[&str]) -> Vec<String> {
        let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let show = |(l, r): (&String, LineReading)| r.ruby.iter().map(|r| format!("{}={}", &l[r.start..r.end], r.text)).collect::<Vec<_>>().join(" ");
        lines.iter().zip(read(&lines)).map(show).collect()
    }
    fn roman(lines: &[&str]) -> Vec<String> {
        read(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>()).into_iter().map(|r| r.roman).collect()
    }
    #[test]
    fn kana_stand_over_the_kanji_they_belong_to() {
        let found = over(&[
            "春が来た　山に来た",
            "東京の大きい空を見上げて",
            "もう一度だけ歌いたいと思った夜のこと",
            "私は学校へ行く",
            "新聞を読んでいる",
            "今日は一人で帰った",
            "お茶とコーヒー",
            "人々の声が聞こえる",
            "取り引き",
        ]);
        assert_eq!(found, [
            "春=はる 来=き 山=やま 来=き",
            "東京=とうきょう 大=おお 空=そら 見上=みあ",
            "一度=いちど 歌=うた 思=おも 夜=よる",
            "私=わたし 学校=がっこう 行=い",
            "新聞=しんぶん 読=よ",
            "今日=きょう 一人=ひとり 帰=かえ",
            "茶=ちゃ",
            "人々=ひとびと 声=こえ 聞=き",
            "取=と 引=ひ",
        ]);
    }
    #[test]
    fn japanese_in_latin_letters_has_words() {
        assert_eq!(roman(&["春が来た", "私は学校へ行った。", "知らないよ、ねえ", "見てるのはコーヒー", "Hello 世界の果て", "「本屋」でマッチを"]), [
            "haru ga kita",
            "watashi wa gakkou e itta.",
            "shiranai yo, nee",
            "miteru no wa koohii",
            "Hello sekai no hate",
            "\"hon'ya\" de matchi o",
        ]);
    }
    #[test]
    fn korean_is_written_as_it_is_spoken() {
        for (line, want) in [
            ("한국어", "hangugeo"), ("꽃피는 산골", "kkotpineun sangol"), ("독립문", "dongnimmun"), ("신라", "silla"), ("설날", "seollal"),
            ("국물", "gungmul"), ("같이", "gachi"), ("좋다", "jota"), ("좋아", "joa"), ("않는", "anneun"), ("없어", "eopseo"),
            ("읽어요", "ilgeoyo"), ("사랑해, oh", "saranghae, oh"), ("왕십리", "wangsimni"), ("축하", "chuka"), ("있어", "isseo"),
        ] {
            assert_eq!(roman(&[line]), [want], "{line}")
        }
    }
    #[test]
    fn chinese_has_tones_and_is_told_from_japanese() {
        assert_eq!(roman(&["春天来了，我们走吧", "OK 你好"]), ["chūn tiān lái le, wǒ men zǒu ba", "OK nǐ hǎo"]);
        assert_eq!(roman(&["春天", "そら"])[1], "sora");
        let of = |l: &[&str]| wanted(l.iter().copied());
        assert_eq!((of(&["春天"]), of(&["春", "そら"]), of(&["나"]), of(&["la", "Привет"])), ((false, true), (true, true), (false, true), (false, false)));
    }
    #[test]
    fn odd_lines_do_no_harm() {
        for line in ["", " ", "っ", "ー", "んあ", "龘龘龘", "𠮷野家で🎵", "ッッ!", "あ".repeat(900).as_str(), "漢字".repeat(400).as_str()] {
            let r = read(&[line.to_string(), "そら".into()]);
            assert_eq!(r.len(), 2);
            assert!(r[0].ruby.iter().all(|r| line.get(r.start..r.end).is_some() && !r.text.is_empty()), "{line}")
        }
    }
}
