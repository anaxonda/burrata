//! The samples are public item metadata, shortened after "Digitized".

use super::*;

fn side_of(
    identifier: &str,
    title: &str,
    creators: &[&str],
    description: &str,
    publisher: &str,
    year: Option<i64>,
) -> RecordSide {
    record_side(&RecordMetadata {
        identifier,
        title,
        creators,
        description,
        publisher,
        year,
    })
}

#[test]
fn performers_and_writers_are_told_apart_from_the_dance_and_transfer_words() {
    let side = side_of(
        "78_alabama-jubilee_the-sundowners-band-bruce-johnson-yellen-cobb_gbia0196403a",
        "ALABAMA JUBILEE",
        &["THE SUNDOWNERS BAND", "BRUCE JOHNSON", "Yellen", "Cobb"],
        "Performer: THE SUNDOWNERS BAND; BRUCE JOHNSON Writer: Yellen; Cobb Square Dance; With Calls; Called by:; Music by. Digitized at 78 revolutions per minute. Matrix number: WC-7444-A Catalog number: 7444-A",
        "Windsor",
        Some(1955),
    );
    assert_eq!(side.title.as_deref(), Some("Alabama Jubilee"));
    assert_eq!(
        side.performer.as_deref(),
        Some("The Sundowners Band, Bruce Johnson")
    );
    assert_eq!(side.composer.as_deref(), Some("Yellen, Cobb"));
    assert_eq!(side.label.as_deref(), Some("Windsor"));
    assert_eq!(side.catalogue_number.as_deref(), Some("7444-A"));
    assert_eq!(side.matrix_number.as_deref(), Some("WC-7444-A"));
    assert_eq!(side.side, Some('A'));
    assert_eq!(side.year, Some(1955));
}

#[test]
fn an_orchestra_keeps_its_name_and_other_ids_stay_out_of_the_number() {
    let side = side_of(
        "78_mi-padecer_cesar-castro-y-su-conjunto-cesar-castro_gbia0030486b",
        "Mi Padecer",
        &["Cesar Castro y Su Conjunto", "Cesar Castro"],
        "Performer: Cesar Castro y Su Conjunto Writer: Cesar Castro Merengue. Digitized at 78 revolutions per minute. Matrix number: F-0785B Catalog number: 0785-B Other IDs from the record include: (1)",
        "Fuentes",
        None,
    );
    assert_eq!(
        side.performer.as_deref(),
        Some("Cesar Castro y Su Conjunto")
    );
    assert_eq!(side.composer.as_deref(), Some("Cesar Castro"));
    assert_eq!(side.catalogue_number.as_deref(), Some("0785-B"));
    assert_eq!(side.side, Some('B'));
    assert_eq!(side.year, None);
}

#[test]
fn what_the_record_does_not_state_stays_empty() {
    let side = side_of(
        "78_alabama-jubilee_walt-minnick_gbia0286525a",
        "ALABAMA JUBILEE",
        &["WALT MINNICK"],
        "Performer: WALT MINNICK Digitized at 78 revolutions per minute. Matrix number: None legible Catalog number: None listed",
        "Midd-town",
        Some(2018),
    );
    assert_eq!(side.performer.as_deref(), Some("Walt Minnick"));
    assert_eq!(side.composer, None);
    assert_eq!(side.matrix_number, None);
    assert_eq!(side.catalogue_number, None);
    // An upload's year is not the record's.
    assert_eq!(side.year, None);
}

#[test]
fn a_name_listed_twice_is_credited_once() {
    let side = side_of(
        "78_a_b_gbia0000001a",
        "Night Drive",
        &["ADA FEN", "Ada Fen"],
        "Performer: ADA FEN; Ada Fen. Digitized at 78 revolutions per minute.",
        "Lantern",
        None,
    );
    assert_eq!(side.performer.as_deref(), Some("Ada Fen"));
}

#[test]
fn without_a_performer_line_the_first_creator_performs() {
    let side = side_of(
        "78_a_b_gbia8000598w",
        "\"ALICE IN WONDERLAND\"",
        &["TALBOT O'FARRELL"],
        "Played by Hawaiian Guitars. Digitized at 78 revolutions per minute.",
        "Regal",
        None,
    );
    assert_eq!(side.title.as_deref(), Some("Alice In Wonderland"));
    assert_eq!(side.performer.as_deref(), Some("Talbot O'Farrell"));
    // A set of several discs has no A or B side.
    assert_eq!(side.side, None);
}

#[test]
fn capitals_become_normal_case_and_numerals_stay() {
    assert_eq!(
        normal_case("ALL GOD'S CHILLUN, PART II", false),
        "All God's Chillun, Part II"
    );
    assert_eq!(
        normal_case("WOODHULL'S OLD TYME MASTERS AND HIS ORCHESTRA", true),
        "Woodhull's Old Tyme Masters and his Orchestra"
    );
    assert_eq!(normal_case("Alte Kameraden", false), "Alte Kameraden");
}

/// `BURRATA_78_SAMPLE=<files> cargo test -p burrata-core record78 -- --ignored --nocapture`
/// counts the complete records of saved search answers (colon-separated files).
#[test]
#[ignore = "needs a saved public metadata sample"]
fn how_many_sampled_records_come_out_complete() {
    let files = std::env::var("BURRATA_78_SAMPLE").expect("BURRATA_78_SAMPLE");
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    let mut total = 0;
    for file in files.split(':') {
        let answer: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        for item in answer["response"]["docs"].as_array().unwrap() {
            let text = |key: &str| item[key].as_str().unwrap_or_default();
            let creators = match &item["creator"] {
                serde_json::Value::String(name) => vec![name.as_str()],
                names => names
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|name| name.as_str())
                    .collect(),
            };
            let side = record_side(&RecordMetadata {
                identifier: text("identifier"),
                title: text("title"),
                creators: &creators,
                description: text("description"),
                publisher: text("publisher"),
                year: item["year"].as_i64().or_else(|| text("year").parse().ok()),
            });
            total += 1;
            let basic = side.title.is_some() && side.performer.is_some();
            let record = basic
                && side.label.is_some()
                && side.catalogue_number.is_some()
                && side.side.is_some();
            for (name, present) in [
                ("1 title", side.title.is_some()),
                ("2 performer", side.performer.is_some()),
                ("3 composer", side.composer.is_some()),
                ("4 label", side.label.is_some()),
                ("5 catalogue number", side.catalogue_number.is_some()),
                ("6 matrix number", side.matrix_number.is_some()),
                ("7 side", side.side.is_some()),
                ("8 year", side.year.is_some()),
                ("title and performer", basic),
                ("with label, number and side", record),
                (
                    "all, with composer and year",
                    record && side.composer.is_some() && side.year.is_some(),
                ),
            ] {
                *counts.entry(name).or_default() += usize::from(present);
            }
        }
    }
    println!("{total} records");
    for (name, count) in counts {
        println!("{name}: {count}");
    }
}
