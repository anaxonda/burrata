//! Accent-insensitive search folding shared by stored search text, query terms and SQL filters.
//! The frontend mirror is `src/lib/search-fold.ts`; keep both in step.
use icu_normalizer::DecomposingNormalizerBorrowed;
use std::borrow::Cow;

/// Characters whose accent-free form is not reachable by decomposition.
fn special(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' | 'ẞ' => "ss",
        'æ' | 'Æ' => "ae",
        'œ' | 'Œ' => "oe",
        'ø' | 'Ø' => "o",
        'ł' | 'Ł' => "l",
        'đ' | 'Đ' => "d",
        'ð' | 'Ð' => "d",
        'þ' | 'Þ' => "th",
        'ħ' | 'Ħ' => "h",
        'ı' => "i",
        // The same letter at the end of a word.
        'ς' => "σ",
        _ => return None,
    })
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Only Latin, Greek and compatibility/fullwidth forms are decomposed; Cyrillic, kana, Hangul
/// and CJK keep their identity (only lowercased) so that "й"≠"и" and "が"≠"か".
fn decomposable(c: char) -> bool {
    matches!(c as u32, 0x00C0..=0x024F | 0x0370..=0x03FF | 0x1E00..=0x1FFF | 0xFB00..=0xFB06 | 0xFF01..=0xFF5E)
}

/// Whether one text is written in Latin letters only and the other one without any: then one can be
/// the translation of the other, which different texts of one script never are.
pub fn in_different_scripts(left: &str, right: &str) -> bool {
    let latin = |text: &str| {
        let mut letters = text
            .chars()
            .filter(|c| c.is_alphabetic())
            .map(|c| matches!(c as u32, 0x0041..=0x024F | 0x1E00..=0x1EFF | 0xFF21..=0xFF5A));
        let first = letters.next()?;
        letters.all(|latin| latin == first).then_some(first)
    };
    latin(left)
        .zip(latin(right))
        .is_some_and(|(left, right)| left != right)
}

/// Lowercase, strip diacritics and expand special Latin letters ("Rosalía" -> "rosalia").
pub fn search_fold(value: &str) -> String {
    if value.is_ascii() {
        return value.to_ascii_lowercase();
    }
    let nfkd = DecomposingNormalizerBorrowed::new_nfkd();
    let mut out = String::with_capacity(value.len());
    let mut buffer = [0_u8; 4];
    for lower in value.chars().flat_map(char::to_lowercase) {
        if is_combining_mark(lower) {
            continue;
        }
        if let Some(text) = special(lower) {
            out.push_str(text);
        } else if decomposable(lower) {
            let decomposed: Cow<str> = nfkd.normalize(lower.encode_utf8(&mut buffer));
            for c in decomposed.chars().filter(|c| !is_combining_mark(*c)) {
                match special(c) {
                    Some(text) => out.push_str(text),
                    None => out.extend(c.to_lowercase()),
                }
            }
        } else {
            out.push(lower);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::search_fold;

    #[test]
    fn folds_accents_case_and_special_letters() {
        for (input, expected) in [
            ("ROSALÍA", "rosalia"),
            ("Rosalía", "rosalia"),
            ("Beyoncé", "beyonce"),
            ("Björk", "bjork"),
            ("Straße", "strasse"),
            ("Æon Œuvre", "aeon oeuvre"),
            ("Łódź Đorđe Þór Møller", "lodz dorde thor moller"),
            ("Dvořák", "dvorak"),
            ("ｆｕｌｌ", "full"),
            ("ﬁnal", "final"),
            ("İstanbul", "istanbul"),
            ("Ελλάδα", "ελλαδα"),
        ] {
            assert_eq!(search_fold(input), expected, "{input}");
        }
    }

    #[test]
    fn agrees_with_the_frontend_on_the_shared_examples() {
        let examples: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/search-fold.json")).unwrap();
        for (list, same) in [("same", true), ("different", false)] {
            for pair in examples[list].as_array().unwrap() {
                let [left, right] = [0, 1].map(|at| search_fold(pair[at].as_str().unwrap()));
                assert_eq!(left == right, same, "{pair}: {left} {right}");
            }
        }
    }

    #[test]
    fn a_translation_is_written_in_another_script() {
        use super::in_different_scripts;
        assert!(in_different_scripts("Red Dragonfly", "고추잠자리"));
        assert!(in_different_scripts("周杰倫", "Jay Chou"));
        for (left, right) in [
            ("Red Dragonfly", "Blue Dragonfly"),
            ("고추잠자리", "나는 너 좋아"),
            ("Red Dragonfly", "고추잠자리 (Live)"),
            ("Red Dragonfly", "1999"),
            ("", "고추잠자리"),
        ] {
            assert!(!in_different_scripts(left, right), "{left} {right}");
        }
    }

    #[test]
    fn leaves_other_scripts_untouched_except_case() {
        assert_eq!(search_fold("Й Привет"), "й привет");
        assert_eq!(search_fold("がぎ 東京 한글"), "がぎ 東京 한글");
        assert_ne!(search_fold("が"), search_fold("か"));
        assert_ne!(search_fold("й"), search_fold("и"));
    }

    #[test]
    fn idempotent_and_ascii_fast_path() {
        assert_eq!(search_fold("Hello World 123"), "hello world 123");
        let once = search_fold("Crème Brûlée");
        assert_eq!(once, "creme brulee");
        assert_eq!(search_fold(&once), once);
    }
}
