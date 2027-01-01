//! Owner-only Places membership and cached location evidence.
use crate::{CommandError, ErrorCode, ServiceCtx};
use burrata_providers::artists::{
    parse_artist_place, ArtistPlace, ArtistService, PlaceGenre, PlaceRelationship,
};
use burrata_store::storage::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

const MAX_OFFSET: usize = 1000;
const MAX_LIMIT: usize = 25;
const MAX_PUBLIC_IDS: usize = 50;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Arguments {
    area_mbid: String,
    country_code: Option<String>,
    #[serde(default)]
    relationship: PlaceRelationship,
    genre: Option<String>,
    #[serde(default)]
    artist_mbids: Vec<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

fn invalid_arguments() -> CommandError {
    CommandError::invalid_argument("Check the MusicBrainz area, artist IDs and page limits")
}

fn normalized_mbid(input: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(input).ok()?.hyphenated().to_string();
    id.eq_ignore_ascii_case(input).then_some(id)
}

fn available_country_code(artists: &ArtistService, input: &str, area_mbid: &str) -> Option<String> {
    // An argument is only a hint. Do not infer association from a country
    // code the caller attached to an unrelated area.
    let area = artists.cached_artist_area(area_mbid)?;
    area.association_country_code()
        .filter(|code| code.eq_ignore_ascii_case(input))
        .map(str::to_owned)
}

pub(super) fn list(ctx: &ServiceCtx, args: &Value) -> Result<Value, CommandError> {
    if burrata_store::storage::is_guest_call()
        || burrata_store::storage::GUEST_CATALOG
            .try_with(|_| ())
            .is_ok()
    {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "The host has not shared this with guests",
        ));
    }

    let args: Arguments = serde_json::from_value(args.clone()).map_err(|_| invalid_arguments())?;
    let area_mbid = normalized_mbid(&args.area_mbid).ok_or_else(invalid_arguments)?;
    let offset = args.offset.unwrap_or(0);
    let limit = args.limit.unwrap_or(MAX_LIMIT);
    if offset > MAX_OFFSET
        || !(1..=MAX_LIMIT).contains(&limit)
        || args.artist_mbids.len() > MAX_PUBLIC_IDS
        || args.country_code.as_ref().is_some_and(|code| {
            code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
    {
        return Err(invalid_arguments());
    }
    let requested = args
        .artist_mbids
        .iter()
        .map(|id| normalized_mbid(id).ok_or_else(invalid_arguments))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let country_code = args
        .country_code
        .as_deref()
        .and_then(|code| available_country_code(&ctx.artists, code, &area_mbid));
    let genre = args
        .genre
        .as_deref()
        .map(PlaceGenre::parse)
        .transpose()
        .map_err(|_| CommandError::invalid_argument("Use one genre tag of up to 80 characters"))?;

    read_page(
        &ctx.store,
        |value| {
            parse_artist_place(
                value,
                &area_mbid,
                country_code.as_deref(),
                args.relationship,
                genre.as_ref(),
            )
        },
        requested,
        offset,
        limit,
    )
}

fn read_page(
    store: &Store,
    mut parse: impl FnMut(&Value) -> Option<ArtistPlace>,
    requested: BTreeSet<String>,
    offset: usize,
    limit: usize,
) -> Result<Value, CommandError> {
    // Read ahead through sparse location evidence, but leave unconsumed raw
    // rows for the next page when enough exact library artists were found.
    let window = (limit * 4).min(MAX_OFFSET - offset + 1);
    let storage_error = |_| CommandError::failed("Could not load library artists by place");
    let raw = store
        .cached_musicbrainz_artist_place_candidates(offset, window + 1)
        .map_err(storage_error)?;
    let raw_count = raw.len();
    let matching = raw
        .into_iter()
        .take(window)
        .enumerate()
        .filter_map(|(index, value)| {
            let item = parse(&value?)?;
            Some((index, item))
        })
        .collect::<Vec<_>>();
    let ids = requested
        .iter()
        .chain(matching.iter().map(|(_, row)| &row.artist.id))
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let membership = store
        .musicbrainz_artist_library_membership(&ids)
        .map_err(storage_error)?;

    let (items, next_offset) =
        membership_page(matching, &membership, offset, limit, window, raw_count);
    let members = requested
        .into_iter()
        .filter(|id| membership.contains(id))
        .chain(items.iter().map(|item| item.artist.id.clone()))
        .collect::<BTreeSet<_>>();
    Ok(json!({
        "items": items,
        "members": members.into_iter().map(|mbid| json!({"mbid":mbid,"plays":null})).collect::<Vec<_>>(),
        "nextOffset": next_offset,
    }))
}

fn membership_page(
    matching: Vec<(usize, ArtistPlace)>,
    members: &HashSet<String>,
    offset: usize,
    limit: usize,
    window: usize,
    raw_count: usize,
) -> (Vec<ArtistPlace>, Option<usize>) {
    let mut items = Vec::new();
    let mut consumed = window.min(raw_count);
    for (index, item) in matching {
        if members.contains(&item.artist.id) {
            items.push(item);
            if items.len() == limit {
                consumed = index + 1;
                break;
            }
        }
    }
    let next_offset =
        (consumed < raw_count && offset + consumed <= MAX_OFFSET).then_some(offset + consumed);
    (items, next_offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CITY: &str = "10000000-0000-4000-8000-000000000001";
    const DIFFERENT_CITY: &str = "20000000-0000-4000-8000-000000000001";
    const FIRST: &str = "30000000-0000-4000-8000-000000000001";
    const SECOND: &str = "40000000-0000-4000-8000-000000000001";
    const CHILE: &str = "82d5f4d6-aed4-3ff5-81d1-5363ac6e97a7";

    fn profile(id: &str, area: &str) -> Value {
        json!({
            "id":id,"name":"Fixture artist","type":"Group",
            "begin-area":{"id":area,"name":"Same place name"},
            "area":{"id":DIFFERENT_CITY,"name":"Same place name"}
        })
    }

    #[test]
    fn places_library_can_match_a_known_country_with_no_cached_area_lookup() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("library.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let artists = ArtistService::new(Arc::clone(&store)).unwrap();
        let country = available_country_code(&artists, "cl", CHILE);
        assert_eq!(country.as_deref(), Some("CL"));
        assert_eq!(available_country_code(&artists, "AR", CHILE), None);
        assert_eq!(available_country_code(&artists, "CL", CITY), None);

        for (id, code) in [(FIRST, "CL"), (SECOND, "AR")] {
            store.save_library_artist(serde_json::from_value(json!({
                "kind":"artist","name":"Fixture artist","provider":"musicbrainz","providerId":id
            })).unwrap()).unwrap();
            let mut raw = profile(id, CITY);
            raw["country"] = json!(code);
            store
                .set_provider_cache("artists.profile.musicbrainz", id, &raw, 60)
                .unwrap();
        }

        let page = read_page(
            &store,
            |value| {
                parse_artist_place(
                    value,
                    CHILE,
                    country.as_deref(),
                    PlaceRelationship::Any,
                    None,
                )
            },
            BTreeSet::new(),
            0,
            25,
        )
        .unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["artist"]["id"], FIRST);
        assert_eq!(page["items"][0]["matchedAssociated"], true);
        assert_eq!(page["items"][0]["matchedBegin"], false);
        assert_eq!(page["members"], json!([{"mbid":FIRST,"plays":null}]));
    }

    #[test]
    fn places_library_can_find_a_cached_artist_outside_the_catalog_page() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        for id in [FIRST, SECOND] {
            store.save_library_artist(serde_json::from_value(json!({
                "kind":"artist","name":"Fixture artist","provider":"musicbrainz","providerId":id
            })).unwrap()).unwrap();
        }
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                SECOND,
                &profile(SECOND, CITY),
                60,
            )
            .unwrap();

        let page = read_page(
            &store,
            |value| parse_artist_place(value, CITY, None, PlaceRelationship::Begin, None),
            BTreeSet::from([FIRST.to_owned(), DIFFERENT_CITY.to_owned()]),
            0,
            25,
        )
        .unwrap();
        assert_eq!(page["items"][0]["artist"]["id"], SECOND);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            page["members"],
            json!([{"mbid":FIRST,"plays":null},{"mbid":SECOND,"plays":null}])
        );
        assert!(page["nextOffset"].is_null());
    }

    #[test]
    fn places_library_filters_cached_genres_and_keeps_requested_membership() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        for (id, genres, tags) in [
            (FIRST, json!([{"name":"folk rock","count":1}]), json!([])),
            (
                SECOND,
                json!([]),
                json!([{"name":"folklore","count":3},{"name":"folk","count":0}]),
            ),
        ] {
            store.save_library_artist(serde_json::from_value(json!({
                "kind":"artist","name":"Fixture artist","provider":"musicbrainz","providerId":id
            })).unwrap()).unwrap();
            let mut raw = profile(id, CITY);
            raw["genres"] = genres;
            raw["tags"] = tags;
            store
                .set_provider_cache("artists.profile.musicbrainz", id, &raw, 60)
                .unwrap();
        }
        let folk = PlaceGenre::parse(" Folk ").unwrap();
        let page = read_page(
            &store,
            |value| parse_artist_place(value, CITY, None, PlaceRelationship::Begin, Some(&folk)),
            BTreeSet::from([SECOND.to_owned()]),
            0,
            25,
        )
        .unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["artist"]["id"], FIRST);
        assert_eq!(page["items"][0]["genres"], json!(["folk rock"]));
        assert_eq!(
            page["members"],
            json!([{"mbid":FIRST,"plays":null},{"mbid":SECOND,"plays":null}])
        );
    }

    #[test]
    fn places_library_pages_keep_exact_evidence_and_unconsumed_candidates() {
        let place = |profile: &Value| {
            parse_artist_place(profile, CITY, None, PlaceRelationship::Begin, None)
        };
        assert!(place(&profile(FIRST, DIFFERENT_CITY)).is_none());
        let first = place(&profile(FIRST, CITY)).unwrap();
        let second = place(&profile(SECOND, CITY)).unwrap();
        assert!(first.matched_begin && !first.matched_associated);
        let membership = HashSet::from([FIRST.into(), SECOND.into()]);
        let (items, next_offset) =
            membership_page(vec![(1, first), (3, second)], &membership, 10, 1, 4, 5);
        assert_eq!(items[0].artist.id, FIRST);
        assert_eq!(next_offset, Some(12));

        let (items, next_offset) = membership_page(vec![], &membership, 12, 1, 4, 5);
        assert!(items.is_empty());
        assert_eq!(next_offset, Some(16));

        let (items, next_offset) = membership_page(vec![], &membership, MAX_OFFSET, 1, 1, 2);
        assert!(items.is_empty());
        assert_eq!(next_offset, None);
    }
}
