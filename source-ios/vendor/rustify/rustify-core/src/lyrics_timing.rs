//! Mends lyrics whose lines or words are timed wrong, with other records of the same song.

use crate::lyrics::{LyricLine, Lyrics, Syllable};

/// Records this close about a line agree on it, in milliseconds.
const AGREE: i64 = 450;
/// A line is wrong when all others have it at least this far away.
const WRONG: i64 = 700;
/// Lines further apart are not the same moment of the song.
const FAR: i64 = 6000;
/// Half of the lines of a copy are as close as this to what it was copied from.
const COPY: i64 = 60;
/// Nobody sings more words in a second.
const FASTEST: f32 = 12.5;

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Where `other` has every line of `ours`, as the distance in time. It may split lines in another way
/// or leave some out, so this looks for the pairs in order that are the closest altogether.
fn distances(ours: &[(String, i64)], other: &Lyrics) -> Vec<Option<i64>> {
    let theirs = keys(other);
    let (n, m) = (ours.len(), theirs.len());
    let score = |i: usize, j: usize| {
        let ((a, at), (b, bt)) = (&ours[i], &theirs[j]);
        let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
        let same = !short.is_empty() && (a == b || short.chars().count() >= 8 && long.starts_with(short.as_str()));
        (same && (at - bt).abs() <= FAR).then(|| 10_000 - (at - bt).abs())
    };
    let mut best = vec![0i64; (n + 1) * (m + 1)];
    let cell = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let pair = score(i, j).map_or(0, |s| s + best[cell(i + 1, j + 1)]);
            best[cell(i, j)] = pair.max(best[cell(i + 1, j)]).max(best[cell(i, j + 1)]);
        }
    }
    let mut out = vec![None; n];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        let here = best[cell(i, j)];
        if here == best[cell(i + 1, j)] {
            i += 1
        } else if here == best[cell(i, j + 1)] {
            j += 1
        } else {
            out[i] = Some(theirs[j].1 - ours[i].1);
            (i, j) = (i + 1, j + 1)
        }
    }
    out
}
fn keys(l: &Lyrics) -> Vec<(String, i64)> {
    let key = |l: &LyricLine| l.words.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    l.lines.iter().map(|l| (key(l), l.start_ms as i64)).collect()
}
fn median(mut v: Vec<i64>) -> Option<i64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}
/// Whether two records come from the same hand. Taps of two people are rarely this close.
fn copied(a: &[Option<i64>], b: &[Option<i64>]) -> bool {
    let both: Vec<i64> = a.iter().zip(b).filter_map(|(a, b)| Some(((*a)? - (*b)?).abs())).collect();
    both.iter().filter(|d| **d <= COPY).count() * 2 >= both.len()
}

/// New times of lines that are wrong: nobody else has them there, and at least two others that do not
/// copy each other agree on where they are.
fn moved(l: &Lyrics, others: &[Lyrics]) -> Vec<Option<u64>> {
    let ours = keys(l);
    let mut out = vec![None; ours.len()];
    let mut hands: Vec<Vec<Option<i64>>> = Vec::new();
    for other in others.iter().filter(|o| o.sync_type != "UNSYNCED" && o.lines.len() <= 400 && ours.len() <= 400) {
        let mut d = distances(&ours, other);
        let known: Vec<i64> = d.iter().flatten().copied().collect();
        if known.len() * 2 < ours.len().max(6) {
            continue;
        }
        // A video may begin a moment later than the song on the album.
        let shift = median(known).unwrap_or(0);
        d.iter_mut().flatten().for_each(|d| *d -= shift);
        if !copied(&d, &vec![Some(0); d.len()]) && !hands.iter().any(|h| copied(h, &d)) {
            hands.push(d)
        }
    }
    for (i, new) in out.iter_mut().enumerate() {
        let votes: Vec<i64> = hands.iter().filter_map(|h| h[i]).collect();
        let (Some(least), Some(most)) = (votes.iter().min(), votes.iter().max()) else { continue };
        if votes.len() >= 2 && most - least <= AGREE && (*least >= WRONG || *most <= -WRONG) {
            *new = Some((ours[i].1 + votes.iter().sum::<i64>() / votes.len() as i64).max(0) as u64)
        }
    }
    // Lines stay in their order.
    loop {
        let at = |i: usize| out[i].unwrap_or(l.lines[i].start_ms);
        let bad = (0..out.len()).find(|&i| out[i].is_some() && (i > 0 && at(i) <= at(i - 1) || i + 1 < out.len() && at(i) >= at(i + 1)));
        let Some(i) = bad else { break };
        out[i] = None
    }
    // This many are another version of the song and not mistakes.
    if out.iter().flatten().count() * 3 > out.len() {
        out.fill(None)
    }
    out
}

/// More words than anybody can sing in that time. In languages without spaces every letter has a cue.
fn rushed(line: &LyricLine) -> bool {
    let (Some(a), Some(b)) = (line.syllables.first(), line.syllables.last()) else { return false };
    let n = line.syllables.len();
    n >= 5 && line.words.trim().contains(char::is_whitespace) && (n - 1) as f32 * 1000. > FASTEST * (b.start_ms.saturating_sub(a.start_ms)) as f32
}
/// How long the song takes for a letter, by the lines that are timed well.
fn pace(l: &Lyrics) -> f32 {
    let one = |l: &LyricLine| {
        let last = l.syllables.last().filter(|_| !rushed(l))?;
        let end = last.end_ms.or(l.end_ms)?;
        Some(((end.saturating_sub(l.start_ms)) * 100 / letters(&l.words).max(1) as u64) as i64)
    };
    median(l.lines.iter().filter_map(one).collect()).map_or(65., |v| (v as f32 / 100.).clamp(30., 160.))
}
/// Gives the words of a line their share of `time` by their letters.
fn spread(line: &mut LyricLine, time: u64) {
    let all = letters(&line.words).max(1) as u64;
    let (words, start) = (&line.words, line.start_ms);
    let at = |byte: usize| start + time * letters(&words[..byte]) as u64 / all;
    line.syllables = line.syllables.iter().map(|s| Syllable { start: s.start, start_ms: at(s.start), end_ms: None }).collect();
    line.end_ms = Some(start + time.max(1));
    if let Some(last) = line.syllables.last_mut() {
        last.end_ms = line.end_ms.filter(|e| *e > last.start_ms)
    }
}

/// Puts lines where they are sung when `others` agree that they are wrong, and slows words down that
/// pass too fast to be true.
pub(crate) fn mend(l: &mut Lyrics, others: &[Lyrics]) {
    if l.sync_type == "UNSYNCED" {
        return;
    }
    let (new, pace) = (moved(l, others), pace(l));
    for (line, to) in l.lines.iter_mut().zip(&new) {
        let Some(to) = *to else { continue };
        let shift = |ms: &mut u64| *ms = (*ms + to).saturating_sub(line.start_ms);
        for s in &mut line.syllables {
            shift(&mut s.start_ms);
            s.end_ms.iter_mut().for_each(shift)
        }
        line.end_ms.iter_mut().for_each(shift);
        line.start_ms = to
    }
    for i in 0..l.lines.len() {
        let next = l.lines.get(i + 1).map(|n| n.start_ms);
        let line = &mut l.lines[i];
        let room = next.map_or(u64::MAX, |n| n.saturating_sub(line.start_ms));
        // Otherwise lines that pass each other are two voices.
        let pushed = new[i].is_some() || new.get(i + 1).is_some_and(Option::is_some);
        let late = pushed && line.syllables.last().is_some_and(|s| s.start_ms.saturating_sub(line.start_ms) >= room);
        let long = (letters(&line.words) as f32 * pace).min(room as f32) as u64;
        let slower = rushed(line) && line.syllables.last().is_some_and(|s| s.start_ms - line.start_ms < long * 3 / 4);
        if room > 0 && (slower || late) {
            spread(line, long)
        } else if pushed {
            line.end_ms = line.end_ms.map(|e| e.min(next.unwrap_or(e)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: [&str; 9] = ["One for the road", "Two for the show", "Again and again", "Again and again", "Three to get ready", "Four to go now", "Five are alive", "Six pick up sticks", "Seven up to heaven"];
    fn song(at: [u64; 9]) -> Lyrics {
        let lines = WORDS.iter().zip(at).map(|(w, start_ms)| LyricLine { start_ms, words: w.to_string(), ..Default::default() }).collect();
        Lyrics { sync_type: "LINE_SYNCED".into(), lines, ..Default::default() }
    }
    fn starts(l: &Lyrics) -> Vec<u64> {
        l.lines.iter().map(|l| l.start_ms).collect()
    }
    const OURS: [u64; 9] = [1000, 5000, 11_000, 12_000, 16_000, 20_000, 24_000, 28_000, 32_000];
    const FIRST: [u64; 9] = [1200, 5150, 8300, 10_300, 16_300, 19_800, 24_250, 28_200, 31_700];
    const SECOND: [u64; 9] = [850, 4750, 8100, 10_000, 15_800, 20_300, 23_800, 27_700, 32_200];

    #[test]
    fn lines_go_where_two_others_have_them() {
        let mut l = song(OURS);
        mend(&mut l, &[song(FIRST), song(SECOND), song(OURS)]);
        assert_eq!(starts(&l), [1000, 5000, 8225, 10_175, 16_000, 20_000, 24_000, 28_000, 32_000]);
    }
    #[test]
    fn one_other_a_copy_or_another_version_change_nothing() {
        let copy = FIRST.map(|t| t + 20);
        // A longer beginning, and two that do not agree.
        let later = |v: [u64; 9]| v.map(|t| t + 3000);
        let mut astray = SECOND;
        astray[2] = 6500;
        astray[3] = 9300;
        for others in [vec![song(FIRST)], vec![song(FIRST), song(copy)], vec![song(later(OURS.map(|t| t + 150))), song(later(OURS))], vec![song(FIRST), song(astray)]] {
            let mut l = song(OURS);
            mend(&mut l, &others);
            assert_eq!(starts(&l), OURS);
        }
        // Somebody else has them there too.
        let third = [1300, 4800, 11_100, 12_300, 16_250, 19_700, 24_300, 27_750, 32_150];
        let mut l = song(OURS);
        mend(&mut l, &[song(FIRST), song(SECOND), song(third)]);
        assert_eq!(starts(&l), OURS);
    }
    fn timed(words: &str, start_ms: u64, step: u64) -> LyricLine {
        let begins = words.char_indices().filter(|(i, c)| !c.is_whitespace() && (*i == 0 || words[..*i].ends_with(' ')));
        let syllables: Vec<_> = begins.enumerate().map(|(n, (start, _))| Syllable { start, start_ms: start_ms + n as u64 * step, end_ms: None }).collect();
        LyricLine { start_ms, end_ms: Some(start_ms + syllables.len() as u64 * step), words: words.into(), syllables }
    }
    #[test]
    fn words_that_pass_too_fast_take_the_pace_of_the_song() {
        let lines = vec![timed("four of them now ok", 0, 300), timed("do you do you do you think", 3000, 30), timed("four of them now ok", 6000, 300), timed("do you do you do you think", 9000, 30), timed("last one of all here", 9500, 300)];
        let mut l = Lyrics { sync_type: "LINE_SYNCED".into(), lines, ..Default::default() };
        mend(&mut l, &[]);
        // 1500 ms for 15 letters.
        let line = &l.lines[1];
        assert_eq!((line.end_ms, line.syllables[1].start_ms, line.syllables[6].start_ms), (Some(5000), 3200, 4500));
        // No more than there is until the next line.
        assert_eq!((l.lines[3].end_ms, l.lines[3].syllables[6].start_ms), (Some(9500), 9375));
        assert_eq!(l.lines[0].syllables[1].start_ms, 300);
    }
    #[test]
    fn words_move_with_their_line_and_end_before_the_next() {
        let mut l = song(OURS);
        l.lines[1] = timed(WORDS[1], 5000, 1000);
        l.lines[2] = timed(WORDS[2], 11_000, 300);
        mend(&mut l, &[song(FIRST), song(SECOND)]);
        assert_eq!((l.lines[2].start_ms, l.lines[2].syllables[1].start_ms, l.lines[2].end_ms), (8225, 8525, Some(9125)));
        assert_eq!(l.lines[1].end_ms, Some(8225), "it does not sing over the line that came closer");
    }
}
