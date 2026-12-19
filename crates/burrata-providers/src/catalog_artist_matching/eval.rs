//! Labelled evaluation set for name-independent artist linking (threshold 2 vs 3).
//!
//! The fixtures are synthetic: artist names, scripts, album titles and years follow the public
//! discography shape of each artist, but track titles and durations are generated. They exist to
//! compare the decision rules; they contain no private library data.

use super::*;
use crate::catalog_artist_corroboration::{RecordingEvidence, ReleaseEvidence};

struct Album {
    a: &'static str,
    b: &'static str,
    year: u16,
    n: usize,
}

/// splitmix64 so that unrelated fixtures are statistically independent.
fn mix(a: usize, b: usize, c: usize) -> u64 {
    let mut z = (a as u64) << 40 ^ (b as u64) << 20 ^ c as u64;
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn dur(seed: usize, i: usize) -> f64 {
    120.0 + (mix(seed, i, 1) % 2000) as f64 / 10.0
}

/// Deterministic jitter in [-1.4, 1.4] (inside the 2 s tolerance).
fn jitter(seed: usize, i: usize) -> f64 {
    (((seed * 7 + i * 13) % 29) as f64 - 14.0) / 10.0
}

/// Catalog for one side. `side_b` swaps titles to the other script and jitters year/duration.
fn side(albums: &[Album], words: (&str, &str), side_b: bool, ids: bool) -> CatalogEvidence {
    let mut cat = CatalogEvidence::default();
    for (ai, album) in albums.iter().enumerate() {
        let title = if side_b { album.b } else { album.a };
        let year = if side_b {
            (album.year as i32 + (ai as i32 % 3) - 1) as u16
        } else {
            album.year
        };
        cat.releases.push(ReleaseEvidence {
            title: title.into(),
            year: Some(year),
            track_count: Some(album.n as u32 + u32::from(side_b && ai == 1)),
            single: false,
        });
        for i in 0..album.n {
            let word = if side_b { words.1 } else { words.0 };
            let d = dur(ai + 11, i) + if side_b { jitter(ai, i) } else { 0.0 };
            cat.recordings.push(RecordingEvidence {
                title: format!("{word} {}-{}", ai + 1, i + 1),
                duration_seconds: Some(d),
                isrc: None,
                release_id: ids.then(|| title.to_owned()),
            });
        }
    }
    cat
}

/// Plausible catalog of an unrelated artist; `salt` varies titles, years, counts and durations.
fn unrelated(salt: usize, common_titles: bool) -> CatalogEvidence {
    const COMMON: &[&str] = &[
        "Home", "Hello", "Love", "Dreams", "Fire", "Gold", "Night", "Silence", "Heart", "Rain",
        "Wild", "Blue", "Forever", "Memories", "Horizon", "Echo", "Shadows", "Sunrise", "Closer",
        "Alive",
    ];
    let mut cat = CatalogEvidence::default();
    for ai in 0..4 {
        let title = if common_titles {
            COMMON[(mix(salt, ai, 4) % COMMON.len() as u64) as usize].to_owned()
        } else {
            format!("Unrelated {salt} {ai}")
        };
        let year = 1975 + (mix(salt, ai, 2) % 45) as u16;
        let n = 8 + (mix(salt, ai, 3) % 6) as usize;
        cat.releases.push(ReleaseEvidence {
            title: title.clone(),
            year: Some(year),
            track_count: Some(n as u32),
            single: false,
        });
        for i in 0..4 {
            cat.recordings.push(RecordingEvidence {
                title: if common_titles && i == 0 {
                    COMMON[(mix(salt, ai, 5) % COMMON.len() as u64) as usize].to_owned()
                } else {
                    format!("Other {salt} {ai} {i}")
                },
                duration_seconds: Some(120.0 + (mix(salt, ai, i + 7) % 2000) as f64 / 10.0),
                isrc: None,
                release_id: Some(title.clone()),
            });
        }
    }
    cat
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Label {
    Positive,
    Negative,
}

struct Case {
    id: String,
    label: Label,
    seed: CatalogEvidence,
    candidates: Vec<(CatalogEvidence, bool)>,
}

fn positive(id: &str, albums: &[Album], words: (&str, &str), ids: bool) -> Case {
    let mut decoys = vec![
        (unrelated(id.len(), true), false),
        (unrelated(id.len() + 5, true), false),
    ];
    decoys.insert(1, (side(albums, words, true, ids), true));
    Case {
        id: id.into(),
        label: Label::Positive,
        seed: side(albums, words, false, ids),
        candidates: decoys,
    }
}

macro_rules! alb {
    ($a:expr, $b:expr, $y:expr, $n:expr) => {
        Album {
            a: $a,
            b: $b,
            year: $y,
            n: $n,
        }
    };
}

fn cases() -> Vec<Case> {
    let mut cases = vec![
        positive(
            "ko Cho Yong-pil",
            &[
                alb!("창밖의 여자", "Outside the Window", 1980, 10),
                alb!("못찾겠다 꾀꼬리", "Mot Chatgetda", 1983, 9),
                alb!("바운스", "Bounce", 2013, 10),
            ],
            ("노래", "Norae"),
            true,
        ),
        positive(
            "ja Shiina Ringo",
            &[
                alb!("無罪モラトリアム", "Muzai Moratorium", 1999, 13),
                alb!("勝訴ストリップ", "Shosho Strip", 2000, 12),
                alb!("加爾基 精液 栗ノ花", "Kalk Samen Kuri no Hana", 2003, 11),
            ],
            ("曲", "Kyoku"),
            true,
        ),
        positive(
            "ja Utada (Latin titles)",
            &[
                alb!("First Love", "First Love", 1999, 12),
                alb!("Distance", "Distance", 2001, 14),
                alb!("Deep River", "Deep River", 2002, 11),
            ],
            ("Song", "Song"),
            true,
        ),
        positive(
            "zh Jay Chou",
            &[
                alb!("范特西", "Fantasy", 2001, 10),
                alb!("八度空间", "The Eight Dimensions", 2002, 10),
                alb!("叶惠美", "Ye Hui Mei", 2003, 11),
            ],
            ("歌", "Ge"),
            true,
        ),
        positive(
            "el Aliki Vougiouklaki",
            &[
                alb!("Η Αλίκη στο Ναυτικό", "I Aliki sto Naftiko", 1961, 9),
                alb!("Το Ρωμαίικο Κορίτσι", "To Romaiiko Koritsi", 1962, 10),
                alb!(
                    "Μια Κυρία στα Μπουζούκια",
                    "Mia Kyria sta Bouzoukia",
                    1969,
                    8
                ),
            ],
            ("Τραγούδι", "Tragoudi"),
            true,
        ),
        positive(
            "ru Kino",
            &[
                alb!("Группа крови", "Gruppa Krovi", 1988, 9),
                alb!("Звезда по имени Солнце", "Zvezda po imeni Solntse", 1989, 8),
                alb!("Чёрный альбом", "Chyorny Albom", 1991, 9),
            ],
            ("Песня", "Pesnya"),
            true,
        ),
        positive(
            "ar Fairuz",
            &[
                alb!("كيفك إنت", "Kifak Inta", 1991, 10),
                alb!("إلى عاصي", "Ila Assi", 1995, 9),
                alb!("ولا كيف", "Wala Keif", 2002, 9),
            ],
            ("أغنية", "Oghniya"),
            true,
        ),
        positive(
            "hi Lata Mangeshkar",
            &[
                alb!("मुग़ल-ए-आज़म", "Mughal-E-Azam", 1960, 12),
                alb!("पाकीज़ा", "Pakeezah", 1972, 11),
                alb!("सिलसिला", "Silsila", 1981, 9),
            ],
            ("गीत", "Geet"),
            true,
        ),
        positive(
            "th Carabao",
            &[
                alb!("เมดอินไทยแลนด์", "Made in Thailand", 1984, 10),
                alb!("ประเพณีมีไว้ให้แหก", "Prapheni Mi Wai Hai Haek", 1983, 9),
                alb!("อเมริกันอันตราย", "American Antarai", 1986, 10),
            ],
            ("เพลง", "Phleng"),
            true,
        ),
        positive(
            "he Ofra Haza",
            &[
                alb!("שירי תימן", "Shirei Teiman", 1984, 10),
                alb!("פרא", "Pera", 1989, 9),
                alb!("קירית", "Kirya", 1992, 10),
            ],
            ("שיר", "Shir"),
            true,
        ),
        positive(
            "pt Joao Gilberto (diacritics)",
            &[
                alb!("Chega de Saudade", "Chega de Saudade", 1959, 12),
                alb!(
                    "O Amor, o Sorriso e a Flor",
                    "O Amor o Sorriso e a Flor",
                    1960,
                    12
                ),
                alb!("João Gilberto", "Joao Gilberto", 1961, 12),
            ],
            ("Faixa", "Faixa"),
            true,
        ),
        positive(
            "es Javier Ruibal (diacritics)",
            &[
                alb!("Física Cuántica", "Fisica Cuantica", 2008, 12),
                alb!("Pura Raza", "Pura Raza", 2002, 11),
                alb!("Mar de Fondo", "Mar de Fondo", 1999, 10),
            ],
            ("Canción", "Cancion"),
            true,
        ),
        positive(
            "Vera GRV, 3 corroborating releases",
            &[
                alb!("Moon Walk", "Moon Walk", 2016, 6),
                alb!("Blue Hour", "Blue Hour", 2018, 7),
                alb!("Static Bloom", "Static Bloom", 2020, 8),
            ],
            ("Vgrv", "Vgrv"),
            true,
        ),
        positive(
            "tracks only (no release ids), Latin",
            &[
                alb!("Alpha Tape", "Alpha Tape", 2010, 5),
                alb!("Beta Tape", "Beta Tape", 2012, 5),
            ],
            ("Cut", "Cut"),
            false,
        ),
    ];

    // Artists with only two releases visible.
    cases.push(positive(
        "ko two releases (distinct titles)",
        &[
            alb!("창밖의 여자", "Outside the Window", 1980, 10),
            alb!("바운스", "Bounce Again", 2013, 10),
        ],
        ("노래", "Norae"),
        true,
    ));
    cases.push(positive(
        "Vera GRV, 2 corroborating releases",
        &[
            alb!("Moon Walk Sessions", "Moon Walk Sessions", 2016, 6),
            alb!("Static Bloom", "Static Bloom", 2020, 8),
        ],
        ("Vgrv", "Vgrv"),
        true,
    ));
    cases.push(positive(
        "two releases with short one-word titles",
        &[
            alb!("Home", "Home", 2010, 10),
            alb!("Hello", "Hello", 2012, 9),
        ],
        ("Cut", "Cut"),
        true,
    ));
    // Split catalog: the same artist is split over two provider identities, each holding half of the
    // releases. The correct outcome is not to guess; a safe rule ends ambiguous or unlinked. We
    // label it negative: "linking to either half" is counted as a false link.
    let shared = [
        alb!("Alpha", "Alpha", 2001, 9),
        alb!("Bravo Road", "Bravo Road", 2003, 10),
        alb!("Charlie Lane", "Charlie Lane", 2005, 9),
        alb!("Delta Park", "Delta Park", 2007, 11),
    ];
    let full = side(&shared, ("Part", "Part"), false, true);
    let half_a = side(&shared[..2], ("Part", "Part"), true, true);
    let half_b = side(&shared[2..], ("Part", "Part"), true, true);
    let mut half_b = half_b;
    for r in &mut half_b.recordings {
        r.title = r
            .title
            .replacen("Part 1-", "Part 3-", 1)
            .replacen("Part 2-", "Part 4-", 1);
    }
    cases.push(Case {
        id: "split catalog (two halves, one with a tie)".into(),
        label: Label::Negative,
        seed: full.clone(),
        candidates: vec![(half_a, false), (half_b, false)],
    });
    // Vera GRV: Latin script, no aliases, one coincidental shared release only.
    {
        let vera = side(
            &[
                alb!("Moon Walk", "Moon Walk", 2016, 6),
                alb!("Blue Hour", "Blue Hour", 2018, 7),
            ],
            ("Vgrv", "Vgrv"),
            false,
            true,
        );
        let mut other = unrelated(41, false);
        other.releases[0] = ReleaseEvidence {
            title: "Moon Walk".into(),
            year: Some(2017),
            track_count: Some(6),
            single: false,
        };
        cases.push(Case {
            id: "Vera GRV, one coincidental release".into(),
            label: Label::Negative,
            seed: vera,
            candidates: vec![(other, false)],
        });
    }
    // Same-name different artists with a common-titled catalog.
    for salt in 0..40 {
        cases.push(Case {
            id: format!("same name, other artist #{salt}"),
            label: Label::Negative,
            seed: unrelated(salt, true),
            candidates: vec![
                (unrelated(salt + 100, true), false),
                (unrelated(salt + 200, true), false),
            ],
        });
    }
    // Cover band: same titles, other durations (one coincidence), 25 years later.
    for salt in 0..10 {
        let original = side(&shared, ("Part", "Part"), false, true);
        let mut cover = side(&shared, ("Part", "Part"), false, true);
        for (i, r) in cover.recordings.iter_mut().enumerate() {
            r.duration_seconds = r
                .duration_seconds
                .map(|d| d + 3.5 + ((i + salt) % 9) as f64);
            if i == salt % 5 {
                r.duration_seconds = r
                    .duration_seconds
                    .map(|d| d - 3.5 - ((i + salt) % 9) as f64 + 0.8);
            }
            r.release_id = Some(format!("Covers {salt}"));
        }
        cover.releases = vec![ReleaseEvidence {
            title: format!("Covers {salt}"),
            year: Some(2026 - salt as u16),
            track_count: Some(10),
            single: false,
        }];
        cases.push(Case {
            id: format!("cover band #{salt}"),
            label: Label::Negative,
            seed: original,
            candidates: vec![(cover, false)],
        });
    }
    // Compilation that carries the artist's tracks with identical durations (release years differ).
    {
        let original = side(&shared, ("Part", "Part"), false, true);
        let mut comp = CatalogEvidence::default();
        comp.releases.push(ReleaseEvidence {
            title: "Hits of the Decade".into(),
            year: Some(2012),
            track_count: Some(20),
            single: false,
        });
        for r in original.recordings.iter().take(6) {
            comp.recordings.push(RecordingEvidence {
                release_id: Some("Hits of the Decade".into()),
                ..r.clone()
            });
        }
        cases.push(Case {
            id: "compilation, release ids present".into(),
            label: Label::Negative,
            seed: original.clone(),
            candidates: vec![(comp, false)],
        });
        let mut comp = CatalogEvidence::default();
        for r in original.recordings.iter().take(6) {
            comp.recordings.push(RecordingEvidence {
                release_id: None,
                ..r.clone()
            });
        }
        let mut tracks_only = original.clone();
        for r in &mut tracks_only.recordings {
            r.release_id = None;
        }
        cases.push(Case {
            id: "compilation, no release ids (worst case)".into(),
            label: Label::Negative,
            seed: tracks_only,
            candidates: vec![(comp, false)],
        });
    }
    // Same-name artist whose single album shares a title/year with ours (coincidence).
    for salt in 0..10 {
        let seed = unrelated(300 + salt, true);
        let mut other = unrelated(400 + salt, true);
        other.releases[0] = ReleaseEvidence {
            title: seed.releases[0].title.clone(),
            year: seed.releases[0].year,
            track_count: seed.releases[0].track_count,
            single: false,
        };
        cases.push(Case {
            id: format!("one coincidental release #{salt}"),
            label: Label::Negative,
            seed,
            candidates: vec![(other, false)],
        });
    }
    // Natural coincidence rate: 300 random same-name pairs drawn from a pool of short common titles.
    for salt in 500..800 {
        cases.push(Case {
            id: format!("random common-title pair #{salt}"),
            label: Label::Negative,
            seed: unrelated(salt, true),
            candidates: vec![(unrelated(salt * 7 + 3, true), false)],
        });
    }
    // Engineered worst case: two coincidental short-title releases (same year, same track count).
    for salt in 0..10 {
        let mut seed = unrelated(900 + salt, true);
        let mut other = unrelated(950 + salt, true);
        for i in 0..2 {
            let r = ReleaseEvidence {
                title: ["Home", "Closer"][i].into(),
                year: Some(2000 + salt as u16),
                track_count: Some(10),
                single: false,
            };
            seed.releases[i] = r.clone();
            other.releases[i] = ReleaseEvidence {
                year: Some(2000 + salt as u16 + (i as u16 % 2)),
                ..r
            };
        }
        cases.push(Case {
            id: format!("two coincidental short titles #{salt}"),
            label: Label::Negative,
            seed,
            candidates: vec![(other, false)],
        });
    }
    // Tribute / cover albums that reuse the original titles and sit within a year of them.
    for salt in 0..5 {
        let original = side(&shared, ("Part", "Part"), false, true);
        let mut tribute = side(&shared, ("Part", "Part"), false, true);
        for (i, r) in tribute.releases.iter_mut().enumerate() {
            r.title = format!("{} (Tribute)", r.title);
            r.year = r.year.map(|y| y + (i as u16 + salt) % 2);
        }
        for r in &mut tribute.recordings {
            r.duration_seconds = r.duration_seconds.map(|d| d + 0.5);
            r.release_id = r.release_id.take().map(|id| format!("{id} (Tribute)"));
        }
        cases.push(Case {
            id: format!("tribute album #{salt}"),
            label: Label::Negative,
            seed: original,
            candidates: vec![(tribute, false)],
        });
    }
    cases
}

#[derive(Default, Debug)]
struct Outcome {
    positives: usize,
    linked_correct: usize,
    negatives: usize,
    false_links: usize,
    wrong_positive_links: usize,
}

fn evaluate(rule: Rule) -> (Outcome, Vec<String>) {
    let mut out = Outcome::default();
    let mut notes = Vec::new();
    for case in cases() {
        let refs: Vec<&CatalogEvidence> = case.candidates.iter().map(|(c, _)| c).collect();
        let decision = decide(&case.seed, &refs, rule);
        match (case.label, decision) {
            (Label::Positive, d) => {
                out.positives += 1;
                match d {
                    Decision::Linked { index, .. } if case.candidates[index].1 => {
                        out.linked_correct += 1
                    }
                    Decision::Linked { .. } => {
                        out.wrong_positive_links += 1;
                        notes.push(format!("WRONG LINK {}", case.id));
                    }
                    _ => notes.push(format!("missed {}", case.id)),
                }
            }
            (Label::Negative, d) => {
                out.negatives += 1;
                if let Decision::Linked { matches, .. } = d {
                    out.false_links += 1;
                    notes.push(format!("FALSE LINK {} {:?}", case.id, matches));
                }
            }
        }
    }
    (out, notes)
}

#[test]
fn threshold_comparison_report() {
    for (name, rule) in [
        ("flat 2 (lead 1)", Rule::Flat(2)),
        ("flat 3 (lead 1)", Rule::Flat(3)),
        ("hybrid 2+lead2 / 3", Rule::Hybrid),
    ] {
        let (o, notes) = evaluate(rule);
        let links = o.linked_correct + o.false_links + o.wrong_positive_links;
        println!(
            "{name}: recall {}/{} = {:.1}%, links {links}, precision {:.1}%, negatives {} with {} false links ({:.1}% clean)",
            o.linked_correct, o.positives,
            100.0 * o.linked_correct as f64 / o.positives as f64,
            100.0 * o.linked_correct as f64 / links.max(1) as f64,
            o.negatives, o.false_links,
            100.0 * (o.negatives - o.false_links) as f64 / o.negatives as f64,
        );
        for note in notes {
            println!("    {note}");
        }
    }
}

#[test]
fn chosen_rule_never_links_negatives_and_finds_most_positives() {
    let (o, notes) = evaluate(Rule::Hybrid);
    assert_eq!(o.false_links, 0, "{notes:?}");
    assert_eq!(o.wrong_positive_links, 0, "{notes:?}");
    assert!(o.linked_correct * 100 >= o.positives * 90, "{notes:?}");
}

#[test]
fn resolution_links_a_differently_named_candidate_only_outside_strict() {
    use crate::artists::ArtistRef;
    use crate::catalog_artist_corroboration::{resolve_with_settings, Candidate, Resolution};
    use burrata_core::models::{ArtistLinkingPreset, ArtistLinkingSettings};
    let case = cases()
        .into_iter()
        .find(|c| c.id == "ko Cho Yong-pil")
        .unwrap();
    let candidates: Vec<Candidate> = case
        .candidates
        .iter()
        .enumerate()
        .map(|(i, (catalog, _))| Candidate {
            artist: ArtistRef {
                provider: "spotify".into(),
                id: format!("id{i}"),
            },
            name: ["Someone Else", "Yong Pil Cho", "Another"][i].into(),
            is_label: false,
            official_channel: false,
            same_name_count_in_provider: 0,
            verified_alias_match: false,
            catalog: Some(catalog.clone()),
        })
        .collect();
    let run = |preset| {
        resolve_with_settings(
            "조용필",
            &[],
            None,
            "spotify",
            true,
            false,
            &case.seed,
            &candidates,
            &ArtistLinkingSettings::for_preset(preset),
        )
    };
    match run(ArtistLinkingPreset::Balanced) {
        Resolution::Linked { artist, evidence } => {
            assert_eq!(artist.id, "id1");
            assert_eq!(evidence.kind_code(), "M");
        }
        other => panic!("expected a link, got {other:?}"),
    }
    assert!(!matches!(
        run(ArtistLinkingPreset::Strict),
        Resolution::Linked { .. }
    ));
}
