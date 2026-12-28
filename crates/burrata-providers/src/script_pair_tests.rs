//! Forty pairs of names in different spellings and scripts, each compared where Burrata compares
//! such names: the search, a name match with and without evidence, and the versions of a title.
use crate::search_names::{pair_matches, spelled_pair_matches};
use burrata_core::{recording_identity::parse_title, text_fold::search_fold};

/// A search finds one by typing the other.
const SEARCH: [(&str, &str); 10] = [
    ("Işık", "Isik"),
    ("Łódź", "Lodz"),
    ("Møller", "Moller"),
    ("Đặng", "Dang"),
    ("Straße", "Strasse"),
    ("ＢＴＳ", "BTS"),
    ("Beyoncé", "Beyonce"),
    ("Ελλάδα", "Ελλαδα"),
    ("ΟΔΟΣ", "οδός"),
    ("Cho Yong-Pil", "Cho Yong Pil"),
];

/// The same name only when an alias or the recording says so.
const WITH_EVIDENCE: [(&str, &str); 20] = [
    ("조용필", "Cho Yong Pil"),
    ("양현경", "Yang Hyun Kyung"),
    ("고추잠자리", "Red Dragonfly"),
    ("그래 걷자", "Let's Walk On"),
    ("椎名林檎", "Sheena Ringo"),
    ("周杰倫", "Jay Chou"),
    ("周杰倫", "周杰伦"),
    ("Αλίκη Βουγιουκλάκη", "Aliki Vougiouklaki"),
    ("Πόσο σ' αγαπώ", "Poso S' Agapo"),
    ("Ђорђе", "Đorđe"),
    ("Сергей", "Sergey"),
    ("Олександр", "Oleksandr"),
    ("Щурците", "Shturtsite"),
    ("أم كلثوم", "Umm Kulthum"),
    ("گوگوش", "Googoosh"),
    ("שירה", "Shira"),
    ("रहमान", "Rahman"),
    ("இளையராஜா", "Ilaiyaraaja"),
    ("เบิร์ด", "Bird"),
    ("大野", "Ohno"),
];

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_search_finds_the_other_spelling() {
    // The search asks for each word on its own, and reads a hyphen as a space.
    let words = |text: &str| search_fold(text).replace('-', " ");
    for (left, right) in SEARCH {
        assert_eq!(words(left), words(right), "{left} {right}");
    }
}

#[test]
fn names_in_another_script_need_evidence() {
    for (native, latin) in WITH_EVIDENCE {
        for (wanted, found) in [(native, latin), (latin, native)] {
            // As an artist, and as a title.
            assert!(
                !spelled_pair_matches(&names(&[wanted]), &names(&["Song"]), found, "Song"),
                "{wanted} {found}"
            );
            assert!(
                !spelled_pair_matches(&names(&["Artist"]), &names(&[wanted]), "Artist", found),
                "{wanted} {found}"
            );
            let known = names(&[wanted, found]);
            assert!(pair_matches(&known, &names(&["Song"]), found, "Song"));
            assert!(pair_matches(&names(&["Artist"]), &known, "Artist", found));
        }
    }
}

#[test]
fn different_names_stay_different() {
    for (left, right) in [
        ("が", "か"),
        ("й", "и"),
        ("कला", "कल"),
        ("A Way", "Away"),
        ("IU", "Yu"),
        ("조용필", "조용필 & 아이유"),
    ] {
        assert_ne!(search_fold(left), search_fold(right));
        let song = names(&["Song"]);
        assert!(!spelled_pair_matches(&names(&[left]), &song, right, "Song"));
        assert!(!spelled_pair_matches(&names(&[right]), &song, left, "Song"));
    }
    for (plain, other) in [
        ("Love", "Love (Live)"),
        ("Love", "Love (Remix)"),
        ("Love", "Love (Karaoke)"),
        ("고추잠자리", "고추잠자리 (라이브)"),
    ] {
        assert!(parse_title(plain).version.is_none(), "{plain}");
        assert!(parse_title(other).version.is_some(), "{other}");
        let artist = names(&["Artist"]);
        assert!(!spelled_pair_matches(
            &artist,
            &names(&[plain]),
            "Artist",
            other
        ));
        assert!(!spelled_pair_matches(
            &artist,
            &names(&[other]),
            "Artist",
            plain
        ));
    }
}
