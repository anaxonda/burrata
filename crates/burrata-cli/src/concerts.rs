use super::{
    field_text, page_args, parse_opts, print_value, project, render_parts, tool_call, Block, Call,
    Format, Globals, Meta, Shape,
};
use serde_json::{json, Value};

const PAGE: u64 = 25;
const MAX_PAGE: u64 = 50;
const MAX_QUERY: usize = 120;
const SONG_PAGE: u64 = 6;
const USAGE: &str = "use concerts artists QUERY, concerts shows ARTIST_ID, concerts venues ARTIST_ID [QUERY], concerts show ARTIST_ID DATE SHOW_ID, concerts songs ARTIST_ID QUERY, concerts collections, or concerts collection COLLECTION_ID [NAME]";

#[derive(Debug, PartialEq)]
pub(super) struct Request {
    pub(super) call: Call,
    view: View,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum View {
    Artists,
    Shows,
    Venues,
    Show,
    Songs,
    Collections,
    CollectionShows,
}

impl View {
    fn listing(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Collections => ("collections", &["id", "name", "showCount", "artistCount"]),
            Self::CollectionShows => (
                "shows",
                &[
                    "artist.name",
                    "artist.id",
                    "date",
                    "id",
                    "venue.name",
                    "venue.location",
                ],
            ),
            Self::Artists => ("artists", &["id", "name", "musicbrainzId", "url"]),
            Self::Shows => (
                "shows",
                &[
                    "id",
                    "date",
                    "venue.name",
                    "venue.location",
                    "sourceCount",
                    "url",
                ],
            ),
            Self::Venues => ("venues", &["id", "name", "location", "showCount"]),
            // `track.id` is what `play` and the queue take.
            Self::Show => ("tracks", &["track.id", "title", "durationSeconds"]),
            Self::Songs => (
                "songs",
                &[
                    "id",
                    "title",
                    "performanceCount",
                    "shows.0.date",
                    "shows.0.id",
                ],
            ),
        }
    }
}

pub(super) fn parse(args: &[String], g: &Globals) -> Result<Request, String> {
    let (mode, rest) = args.split_first().ok_or(USAGE)?;
    let offset = g.offset.filter(|offset| *offset > 0);
    if offset.is_some()
        && !matches!(
            mode.as_str(),
            "artists" | "shows" | "venues" | "songs" | "collection"
        )
    {
        return Err(
            "--offset is available with concerts artists, shows, venues, songs or collection"
                .into(),
        );
    }
    let (view, tool, args) = match mode.as_str() {
        "artists" => {
            let o = parse_opts(rest, &[], &[])?;
            let mut args = Value::Object(page_args(g, PAGE, MAX_PAGE));
            args["query"] = json!(query(&o.pos)?);
            (View::Artists, "search_live_artists", args)
        }
        "shows" => {
            let o = parse_opts(rest, &["--year", "--date", "--venue", "--cursor"], &[])?;
            let [artist] = o.pos.as_slice() else {
                return Err("concerts shows needs exactly one artist ID".into());
            };
            let mut args = Value::Object(page_args(g, PAGE, MAX_PAGE));
            args["artistId"] = json!(id(artist)?);
            if let Some(venue) = o.val("--venue") {
                args["venueId"] = json!(id(venue)?);
            }
            if let Some(year) = o.val("--year") {
                let year = year
                    .parse::<u16>()
                    .ok()
                    .filter(|year| (1..=9999).contains(year))
                    .ok_or("--year needs a year from 1 through 9999")?;
                args["year"] = json!(year);
            }
            let cursor = o.val("--cursor");
            if let Some(date) = o.val("--date") {
                if o.val("--year").is_some() || cursor.is_some() || offset.is_some() {
                    return Err(
                        "--date cannot be combined with --year, --cursor or --offset".into(),
                    );
                }
                args["date"] = json!(exact_date(date)?);
            }
            if let Some(cursor) = cursor {
                if offset.is_some() {
                    return Err("use either --cursor or --offset to continue a page".into());
                }
                args["cursor"] = json!(id(cursor)?);
            }
            (View::Shows, "list_live_shows", args)
        }
        "venues" => {
            let o = parse_opts(rest, &[], &[])?;
            let (artist, terms) = o
                .pos
                .split_first()
                .ok_or("concerts venues needs an artist ID")?;
            let mut args = Value::Object(page_args(g, PAGE, MAX_PAGE));
            args["artistId"] = json!(id(artist)?);
            if !terms.is_empty() {
                args["query"] = json!(query(terms)?);
            }
            (View::Venues, "list_live_venues", args)
        }
        "show" => {
            let o = parse_opts(rest, &[], &["--setlist"])?;
            let [artist, date, show] = o.pos.as_slice() else {
                return Err("use concerts show ARTIST_ID YYYY-MM-DD SHOW_ID [--setlist]".into());
            };
            let mut args =
                json!({"artistId": id(artist)?, "date": exact_date(date)?, "showId": id(show)?});
            if o.has("--setlist") {
                args["setlist"] = json!(true);
            }
            (View::Show, "get_live_show", args)
        }
        "songs" => {
            let o = parse_opts(rest, &["--viewed-shows"], &[])?;
            let (artist, terms) = o
                .pos
                .split_first()
                .ok_or("concerts songs needs an artist ID and song title")?;
            let mut args = Value::Object(page_args(g, SONG_PAGE, SONG_PAGE));
            args["artistId"] = json!(id(artist)?);
            args["query"] = json!(query(terms)?);
            if let Some(references) = o.val("--viewed-shows") {
                let references = references
                    .split(',')
                    .map(|reference| {
                        let (date, show) = reference
                            .split_once('=')
                            .ok_or("--viewed-shows expects DATE=SHOW_ID entries")?;
                        Ok::<Value, String>(json!({"id": id(show)?, "date": exact_date(date)?}))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if references.len() > 4 {
                    return Err("--viewed-shows accepts up to four show references".into());
                }
                args["viewedShows"] = json!(references);
            }
            (View::Songs, "search_live_songs", args)
        }
        "collections" => {
            if !rest.is_empty() {
                return Err("concerts collections takes no arguments".into());
            }
            (View::Collections, "list_live_collections", json!({}))
        }
        "collection" => {
            let o = parse_opts(rest, &["--venue", "--from", "--to"], &[])?;
            let (collection, terms) = o
                .pos
                .split_first()
                .ok_or("concerts collection needs a collection ID")?;
            let mut args = Value::Object(page_args(g, PAGE, MAX_PAGE));
            args["collectionId"] = json!(id(collection)?);
            if !terms.is_empty() {
                args["query"] = json!(query(terms)?);
            }
            if let Some(venue) = o.val("--venue") {
                args["venues"] = json!([query(&[venue.to_string()])?]);
            }
            for (flag, key) in [("--from", "yearFrom"), ("--to", "yearTo")] {
                if let Some(year) = o.val(flag) {
                    args[key] = json!(year
                        .parse::<u16>()
                        .ok()
                        .filter(|year| (1..=9999).contains(year))
                        .ok_or_else(|| format!("{flag} needs a year from 1 through 9999"))?);
                }
            }
            (View::CollectionShows, "list_live_collection_shows", args)
        }
        _ => return Err(USAGE.into()),
    };
    Ok(Request {
        call: tool_call(tool, args),
        view,
    })
}

fn query(parts: &[String]) -> Result<String, String> {
    let joined = parts.join(" ");
    let text = joined.trim();
    if text.is_empty() || text.starts_with('-') || text.chars().count() > MAX_QUERY {
        return Err(format!(
            "a concert search needs 1 to {MAX_QUERY} characters"
        ));
    }
    Ok(text.to_string())
}

fn id(value: &str) -> Result<&str, String> {
    if value.is_empty()
        || value.starts_with("--")
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("use an exact ID or cursor from the previous Burrata response".into());
    }
    Ok(value)
}

fn exact_date(value: &str) -> Result<&str, String> {
    let invalid = || "date must be a calendar date in YYYY-MM-DD form".to_string();
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .any(|i| !bytes[*i].is_ascii_digit())
    {
        return Err(invalid());
    }
    let year = value[..4].parse::<u16>().map_err(|_| invalid())?;
    let month = value[5..7].parse::<usize>().map_err(|_| invalid())?;
    let day = value[8..].parse::<u8>().map_err(|_| invalid())?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        0,
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year == 0 || day == 0 || day > days.get(month).copied().unwrap_or(0) {
        return Err(invalid());
    }
    Ok(value)
}

pub(super) fn print(req: &Request, result: Value, g: &Globals) {
    if g.raw {
        print_value(&result, true);
    } else if g.format == Format::Json {
        print_value(
            &project_result(req.view, result, g.fields.as_deref()),
            false,
        );
    } else {
        let (body, notes) = display(req.view, result, g.format, g.fields.as_deref());
        for note in notes {
            eprintln!("{note}");
        }
        println!("{body}");
    }
}

fn project_result(view: View, mut result: Value, fields: Option<&[String]>) -> Value {
    let Some(fields) = fields else {
        return result;
    };
    let listing = view.listing().0;
    let project_rows = |value: &mut Value| {
        if let Some(items) = value.get_mut(listing).and_then(Value::as_array_mut) {
            for row in items {
                *row = project(row, fields);
            }
        }
    };
    if view == View::Show {
        if let Some(sources) = result.get_mut("sources").and_then(Value::as_array_mut) {
            for source in sources {
                project_rows(source);
            }
        }
    } else {
        project_rows(&mut result);
    }
    result
}

fn display(
    view: View,
    mut result: Value,
    format: Format,
    fields: Option<&[String]>,
) -> (String, Vec<String>) {
    clean_display(&mut result);
    let (key, defaults) = view.listing();
    let defaults = defaults
        .iter()
        .map(|field| (*field).to_owned())
        .collect::<Vec<_>>();
    let fields = fields.unwrap_or(&defaults);
    let block = |container: &Value| Block {
        shape: Shape::Entities,
        items: container[key].as_array().cloned().unwrap_or_default(),
        meta: Meta::default(),
        header: None,
    };
    let mut notes = vec!["# Relisten".into()];
    match result["coverage"].as_str() {
        Some("catalog") => notes.push("# Coverage: Relisten song catalog".into()),
        Some("viewedShows") => notes.push("# Partial coverage: supplied shows only".into()),
        Some("unavailable") => notes.push("# No song index or usable supplied shows".into()),
        _ => {}
    }
    if let Some(cursor) = result["nextCursor"].as_str() {
        notes.push(format!("# More results: --cursor {cursor}"));
    } else if let Some(offset) = result["nextOffset"].as_u64() {
        notes.push(format!("# More results: --offset {offset}"));
    } else if result["truncated"].as_bool() == Some(true) {
        notes.push("# Some matches or details are unavailable in this response".into());
    }
    if let Some(years) = result["years"].as_array().filter(|years| !years.is_empty()) {
        let years = years
            .iter()
            .filter_map(|row| row["year"].as_u64())
            .collect::<Vec<_>>();
        if let (Some(first), Some(last)) = (years.last(), years.first()) {
            notes.push(format!(
                "# Browse {first}–{last} with --year YYYY. JSON includes the available years."
            ));
        }
    }
    if view != View::Show {
        let block = block(&result);
        if block.items.is_empty() {
            notes.push("# No matches".into());
        }
        return (render_parts(&block, format, Some(fields)).0, notes);
    }
    let show = &result["show"];
    let mut lines = vec![format!(
        "{}\t{}\t{}",
        field_text(show, "date", 12),
        field_text(show, "venue.name", 80),
        field_text(show, "url", 160)
    )];
    let sources = result["sources"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if sources.is_empty() {
        notes.push("# No recording sources published".into());
    }
    if result["setlistAvailable"].as_bool() == Some(true) {
        notes.push("# Song names are missing: --setlist asks setlist.fm with your key".into());
    }
    if let Some(error) = result["setlist"]["error"].as_str() {
        notes.push(format!("# {error}"));
    } else if let Some(url) = result["setlist"]["url"].as_str() {
        notes.push(format!("# Setlist from setlist.fm: {url}"));
    }
    for source in sources {
        lines.push(format!(
            "\n{}\t{}\t{}",
            field_text(source, "id", 80),
            field_text(source, "name", 120),
            field_text(source, "url", 220)
        ));
        let tracks = block(source);
        if tracks.items.is_empty() {
            lines.push("No tracklist published".into());
        } else {
            lines.push(render_parts(&tracks, format, Some(fields)).0);
        }
    }
    (lines.join("\n"), notes)
}

fn clean_display(value: &mut Value) {
    match value {
        Value::String(text) if text.chars().any(char::is_control) => {
            *text = text
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
        }
        Value::Array(rows) => rows.iter_mut().for_each(clean_display),
        Value::Object(object) => object.values_mut().for_each(clean_display),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{is_mutating, parse_args, Action};

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    fn read_call(parts: &[&str]) -> Call {
        let parsed = parse_args(&args(parts), None).unwrap();
        assert!(!is_mutating(&parsed.action));
        match parsed.action {
            Action::Concerts(req) => req.call,
            other => panic!("unexpected action {other:?}"),
        }
    }

    #[test]
    fn concert_commands_use_read_only_tools_and_preserve_pagination() {
        assert_eq!(
            read_call(&["--read-only", "concerts", "artists", "Example", "Artist"]),
            tool_call(
                "search_live_artists",
                json!({"query":"Example Artist","limit":25})
            )
        );
        assert_eq!(
            read_call(&[
                "concerts", "shows", "artist_a", "--venue", "venue_v", "--cursor", "-opaque",
                "--limit", "40"
            ]),
            tool_call(
                "list_live_shows",
                json!({"artistId":"artist_a","venueId":"venue_v","cursor":"-opaque","limit":40})
            )
        );
        assert_eq!(
            read_call(&["concerts", "shows", "artist_a", "--year", "1977", "--offset", "25"]),
            tool_call(
                "list_live_shows",
                json!({"artistId":"artist_a","year":1977,"offset":25,"limit":25})
            )
        );
        assert_eq!(
            read_call(&[
                "concerts",
                "venues",
                "artist_a",
                "Example City",
                "--offset",
                "10"
            ]),
            tool_call(
                "list_live_venues",
                json!({"artistId":"artist_a","query":"Example City","offset":10,"limit":25})
            )
        );
        assert_eq!(
            read_call(&["concerts", "show", "artist_a", "2000-02-29", "show_b"]),
            tool_call(
                "get_live_show",
                json!({"artistId":"artist_a","date":"2000-02-29","showId":"show_b"})
            )
        );
        assert_eq!(
            read_call(&[
                "concerts",
                "show",
                "artist_a",
                "2000-02-29",
                "show_b",
                "--setlist"
            ]),
            tool_call(
                "get_live_show",
                json!({"artistId":"artist_a","date":"2000-02-29","showId":"show_b","setlist":true})
            )
        );
        assert_eq!(
            read_call(&[
                "concerts",
                "songs",
                "artist_a",
                "Song",
                "--viewed-shows",
                "1977-05-08=show_b,1977-05-09=show_c"
            ]),
            tool_call(
                "search_live_songs",
                json!({"artistId":"artist_a","query":"Song","limit":6,"viewedShows":[{"id":"show_b","date":"1977-05-08"},{"id":"show_c","date":"1977-05-09"}]})
            )
        );
        for tool in [
            "search_live_artists",
            "list_live_shows",
            "list_live_venues",
            "get_live_show",
            "search_live_songs",
            "list_live_collections",
            "list_live_collection_shows",
        ] {
            let parsed = parse_args(&args(&["--read-only", "call", tool]), None).unwrap();
            assert!(!is_mutating(&parsed.action));
        }
    }

    #[test]
    fn collection_commands_read_one_collection_with_its_filters() {
        assert_eq!(
            read_call(&["concerts", "collections"]),
            tool_call("list_live_collections", json!({}))
        );
        assert_eq!(
            read_call(&[
                "concerts",
                "collection",
                "collection_c",
                "Crew",
                "--venue",
                "Example Hall",
                "--from",
                "1991",
                "--offset",
                "25"
            ]),
            tool_call(
                "list_live_collection_shows",
                json!({"collectionId":"collection_c","query":"Crew","venues":["Example Hall"],"yearFrom":1991,"offset":25,"limit":25})
            )
        );
        assert!(parse_args(&args(&["concerts", "collections", "extra"]), None).is_err());
    }

    #[test]
    fn rejects_ambiguous_dates_and_unknown_arguments() {
        for parts in [
            &["concerts", "artists"][..],
            &[
                "concerts",
                "show",
                "artist_a",
                "1977-05-08",
                "show_b",
                "--offset",
                "2",
            ],
            &["concerts", "shows", "artist_a", "--date", "1900-02-29"],
            &[
                "concerts",
                "shows",
                "artist_a",
                "--date",
                "1977-05-08",
                "--year",
                "1977",
            ],
            &[
                "concerts", "shows", "artist_a", "--cursor", "opaque", "--offset", "2",
            ],
            &["concerts", "songs", "artist_a", "Song", "--unknown"],
            &[
                "concerts",
                "songs",
                "artist_a",
                "Song",
                "--viewed-shows",
                "show_b",
            ],
            &[
                "concerts",
                "songs",
                "artist_a",
                "Song",
                "--viewed-shows",
                "1977-05-08=a,1977-05-08=b,1977-05-08=c,1977-05-08=d,1977-05-08=e",
            ],
        ] {
            assert!(parse_args(&args(parts), None).is_err(), "{parts:?}");
        }
    }

    #[test]
    fn human_detail_keeps_sources_and_tracklists_separate_and_sanitizes_terminal_text() {
        let result = json!({"provider":"relisten","show":{"date":"1977-05-08"},"sources":[
            {"id":"one","name":"Soundboard\u{1b}[2J","tracks":[{"id":"first","title":"Song One","durationSeconds":65.0}]},
            {"id":"two","name":"Audience","tracks":[]}
        ],"truncated":false});
        let (body, notes) = display(View::Show, result, Format::Table, None);
        assert!(body.find("Soundboard").unwrap() < body.find("Song One").unwrap());
        assert!(body.find("Song One").unwrap() < body.find("Audience").unwrap());
        assert!(body.contains("1:05"));
        assert!(body.contains("No tracklist published"));
        assert!(!body.contains('\u{1b}'));
        assert_eq!(notes, ["# Relisten"]);
    }

    #[test]
    fn retains_song_coverage_and_provider_metadata_in_json_and_human_views() {
        let result = json!({"provider":"relisten","coverage":"viewedShows","songs":[{"id":"a","title":"Song","shows":[]}],"truncated":true});
        let out = project_result(View::Songs, result.clone(), Some(&["title".to_string()]));
        assert_eq!(out["coverage"], "viewedShows");
        assert_eq!(out["provider"], "relisten");
        assert_eq!(out["songs"], json!([{"title":"Song"}]));
        let (body, notes) = display(View::Songs, result, Format::Compact, None);
        assert!(body.contains("Song"));
        assert!(notes
            .iter()
            .any(|note| note.contains("supplied shows only")));
    }
}
