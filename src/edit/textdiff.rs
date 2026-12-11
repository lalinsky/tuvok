//! Word diffs of short texts, for showing how two values differ inline.

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// A piece of an inline diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// In both texts.
    Same(String),
    /// Only in the old text.
    Removed(String),
    /// Only in the new text.
    Added(String),
}

/// Texts with more tokens than this aren't diffed.
const MAX_TOKENS: usize = 200;

fn is_word(token: &str) -> bool {
    token.chars().any(char::is_alphanumeric)
}

/// The longest common subsequence of `a[i..]` and `b[j..]`, for all `i`
/// and `j`, with each equal token counting `weight`.
fn lcs_table(
    a: &[&str],
    b: &[&str],
    eq: impl Fn(&str, &str) -> bool,
    weight: impl Fn(&str) -> usize,
) -> Vec<Vec<usize>> {
    let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if eq(a[i], b[j]) {
                lcs[i + 1][j + 1] + weight(a[i])
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    lcs
}

/// How `old` turns into `new`, word by word. `None` when they have too
/// little in common for an inline diff to be readable, or are too long.
/// Both are compared in composed Unicode, as they look.
pub fn diff(old: &str, new: &str) -> Option<Vec<Piece>> {
    let (old, new): (String, String) = (old.nfc().collect(), new.nfc().collect());
    if old == new {
        return Some(vec![Piece::Same(new)]);
    }
    // Words, spaces and punctuation, with each Chinese or Japanese
    // character a word of its own.
    let a: Vec<&str> = old.split_word_bounds().collect();
    let b: Vec<&str> = new.split_word_bounds().collect();
    if a.len() > MAX_TOKENS || b.len() > MAX_TOKENS {
        return None;
    }

    // Readable when, ignoring case, a third of the shorter text is in both.
    let word_chars = |t: &str| if is_word(t) { t.chars().count() } else { 0 };
    let letters = |tokens: &[&str]| tokens.iter().map(|t| word_chars(t)).sum::<usize>();
    let common = lcs_table(&a, &b, |x, y| x.to_lowercase() == y.to_lowercase(), word_chars)[0][0];
    if common == 0 || common * 3 < letters(&a).min(letters(&b)) {
        return None;
    }

    let lcs = lcs_table(&a, &b, |x, y| x == y, |_| 1);
    let mut pieces: Vec<Piece> = Vec::new();
    let mut push = |piece: Piece| {
        let merged = match (pieces.last_mut(), &piece) {
            (Some(Piece::Same(s)), Piece::Same(t))
            | (Some(Piece::Removed(s)), Piece::Removed(t))
            | (Some(Piece::Added(s)), Piece::Added(t)) => {
                s.push_str(t);
                true
            }
            _ => false,
        };
        if !merged {
            pieces.push(piece);
        }
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            push(Piece::Same(a[i].into()));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            push(Piece::Removed(a[i].into()));
            i += 1;
        } else {
            push(Piece::Added(b[j].into()));
            j += 1;
        }
    }
    Some(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(old: &str, new: &str) -> String {
        diff(old, new)
            .unwrap()
            .iter()
            .map(|p| match p {
                Piece::Same(s) => s.clone(),
                Piece::Removed(s) => format!("[-{s}]"),
                Piece::Added(s) => format!("[+{s}]"),
            })
            .collect()
    }

    #[test]
    fn inline_diffs() {
        assert_eq!(show("Their Law", "Their Law"), "Their Law");
        assert_eq!(show("…", "…"), "…");
        assert_eq!(show("Break and Enter", "Break & Enter"), "Break [-and][+&] Enter");
        assert_eq!(show("Speedway", "Speedway (Theme From Fastlane)"), "Speedway[+ (Theme From Fastlane)]");
        assert_eq!(
            show("Smack my Bitch up (remaster)", "Smack My Bitch Up"),
            "Smack [-my][+My] Bitch [-up (remaster)][+Up]"
        );
        assert_eq!(show("Intro", "intro"), "[-Intro][+intro]");
        assert_eq!(show("1-03", "1-3"), "1-[-03][+3]");
        assert_eq!(diff("Completely Other", "Breathe"), None);
        // One short word in common isn't enough.
        assert_eq!(diff("1 Love", "The Narcotic Suite: 1"), None);
        assert_eq!(diff("", "Intro"), None);
    }

    #[test]
    fn unicode() {
        // Decomposed, as in macOS file names, and composed look the same.
        assert_eq!(show("Cafe\u{301} del Mar", "Caf\u{e9} del Mar"), "Caf\u{e9} del Mar");
        assert_eq!(show("Cafe del Mar", "Caf\u{e9} del Mar"), "[-Cafe][+Caf\u{e9}] del Mar");
        assert_eq!(show("酸素の歌", "酸素の唄"), "酸素の[-歌][+唄]");
    }
}
