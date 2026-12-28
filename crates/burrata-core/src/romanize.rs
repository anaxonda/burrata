//! Latin spellings of Greek and Cyrillic names, and the ways a long Japanese vowel is written.
//! They only word a search. A guessed spelling never says that two names are the same.

const GREEK: [(&str, &str); 24] = [
    ("α", "a"),
    ("β", "v"),
    ("γ", "g"),
    ("δ", "d"),
    ("ε", "e"),
    ("ζ", "z"),
    ("η", "i"),
    ("θ", "th"),
    ("ι", "i"),
    ("κ", "k"),
    ("λ", "l"),
    ("μ", "m"),
    ("ν", "n"),
    ("ξ", "x"),
    ("ο", "o"),
    ("π", "p"),
    ("ρ", "r"),
    ("σ", "s"),
    ("τ", "t"),
    ("υ", "y"),
    ("φ", "f"),
    ("χ", "ch"),
    ("ψ", "ps"),
    ("ω", "o"),
];

fn greek(word: &str) -> String {
    let letters = word.chars().collect::<Vec<_>>();
    let mut out = String::new();
    let mut at = 0;
    while at < letters.len() {
        let next = letters.get(at + 1).copied();
        let pair = match (letters[at], next) {
            ('ο', Some('υ')) => Some("ou"),
            ('γ', Some('γ')) => Some("ng"),
            ('γ', Some('χ')) => Some("nch"),
            ('μ', Some('π')) if at == 0 => Some("b"),
            ('ν', Some('τ')) if at == 0 => Some("d"),
            (vowel @ ('α' | 'ε'), Some('υ')) => {
                let voiced = letters
                    .get(at + 2)
                    .is_some_and(|after| "αβγδεζηιλμνορυω".contains(*after));
                Some(match (vowel, voiced) {
                    ('α', true) => "av",
                    ('α', false) => "af",
                    (_, true) => "ev",
                    (_, false) => "ef",
                })
            }
            _ => None,
        };
        if let Some(pair) = pair {
            out.push_str(pair);
            at += 2;
            continue;
        }
        let letter = letters[at];
        match GREEK.iter().find(|(from, _)| from.starts_with(letter)) {
            Some((_, to)) => out.push_str(to),
            None => out.push(letter),
        }
        at += 1;
    }
    out
}

/// `bulgarian` reads щ and ъ the Bulgarian way; the letters alone do not always tell.
fn cyrillic(word: &str, bulgarian: bool) -> String {
    let serbian = word.contains(['ђ', 'ј', 'љ', 'њ', 'ћ', 'џ']);
    let ukrainian = word.contains(['і', 'ї', 'є', 'ґ']);
    word.chars()
        .map(|letter| {
            let to = match letter {
                'ж' if serbian => "ž",
                'ч' if serbian => "č",
                'ш' if serbian => "š",
                'ц' if serbian => "c",
                'х' if serbian => "h",
                'г' if ukrainian => "h",
                'и' if ukrainian => "y",
                'щ' if bulgarian => "sht",
                'ъ' if bulgarian => "a",
                'а' => "a",
                'б' => "b",
                'в' => "v",
                'г' | 'ґ' => "g",
                'д' => "d",
                'е' | 'э' | 'ё' => "e",
                'ж' => "zh",
                'з' => "z",
                'и' | 'і' => "i",
                'й' | 'ы' => "y",
                'к' => "k",
                'л' => "l",
                'м' => "m",
                'н' => "n",
                'о' => "o",
                'п' => "p",
                'р' => "r",
                'с' => "s",
                'т' => "t",
                'у' => "u",
                'ф' => "f",
                'х' => "kh",
                'ц' => "ts",
                'ч' => "ch",
                'ш' => "sh",
                'щ' => "shch",
                'ъ' | 'ь' => "",
                'ю' => "yu",
                'я' => "ya",
                'ї' => "yi",
                'є' => "ye",
                'ђ' => "đ",
                'ј' => "j",
                'љ' => "lj",
                'њ' => "nj",
                'ћ' => "ć",
                'џ' => "dž",
                other => return other.to_string(),
            };
            to.to_owned()
        })
        .collect()
}

fn words(text: &str, spell: impl Fn(&str) -> String) -> String {
    text.split_whitespace()
        .map(spell)
        .collect::<Vec<_>>()
        .join(" ")
}

/// At most two other spellings to search `text` by, the likeliest first. Empty for a text these
/// rules say nothing about, or one that mixes scripts.
pub fn search_spellings(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let letters = || lower.chars().filter(|c| c.is_alphabetic());
    if text.chars().count() > 200 || letters().next().is_none() {
        return Vec::new();
    }
    let mut found = if letters().all(|c| matches!(c as u32, 0x0370..=0x03FF | 0x1F00..=0x1FFF)) {
        vec![words(&crate::text_fold::search_fold(text), greek)]
    } else if letters().all(|c| matches!(c as u32, 0x0400..=0x045F | 0x0490..=0x0491)) {
        [false, true]
            .map(|bulgarian| words(&lower, |word| cyrillic(word, bulgarian)))
            .to_vec()
    } else if lower.contains(['ō', 'ū']) {
        [("ou", "uu"), ("oh", "u")]
            .map(|(o, u)| lower.replace('ō', o).replace('ū', u))
            .to_vec()
    } else {
        Vec::new()
    };
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::search_spellings;

    #[test]
    fn names_get_their_common_latin_spellings() {
        for (name, expected) in [
            ("Αυγή", vec!["avgi"]),
            ("Αλίκη Βουγιουκλάκη", vec!["aliki vougiouklaki"]),
            ("Πόσο σ' αγαπώ", vec!["poso s' agapo"]),
            ("Ευτυχία", vec!["eftychia"]),
            ("Μπάμπης", vec!["bampis"]),
            ("Сергей", vec!["sergey"]),
            ("Олександр", vec!["oleksandr"]),
            ("Київ", vec!["kyyiv"]),
            ("Ђорђе", vec!["đorđe"]),
            ("Щурците", vec!["shchurtsite", "shturtsite"]),
            ("Ōno", vec!["ouno", "ohno"]),
        ] {
            assert_eq!(search_spellings(name), expected, "{name}");
        }
    }

    #[test]
    fn nothing_is_guessed_for_other_names() {
        for name in [
            "",
            "123",
            "Beyoncé",
            "周杰倫",
            "조용필",
            "大野",
            "أم كلثوم",
            "Сергей (Sergey)",
        ] {
            assert!(search_spellings(name).is_empty(), "{name}");
        }
    }
}
