use super::*;
use crate::album_fallback::tests::{song, store};

const LIST: &str = "PL0123456789abcde";

fn release() -> (AlbumFacts, PlaylistText, Vec<Track>) {
    let songs:Vec<_>=[("Summer Tide",212.),("Glass Harbour",186.),("The Lanterns of the Harbor",153.),("Orchard Road",303.),("Evening Star",271.)].into_iter()
        .enumerate().map(|(i,(title,seconds))|Track {
            provider_id:format!("{i}"),track_number:Some(i as u32+1),
            provenance:json!({"catalog":{"albumId":"42"},"libraryAlbumSnapshot":{"complete":true,"total":5}}),
            ..song(&format!("deezer:{i}"),title,seconds)
        }).collect();
    let videos=songs.iter().enumerate().map(|(i,t)|Track{
        provider:"youtube".into(),provider_id:format!("video-{i:05}"),artist:"Archive".into(),
        title:format!("{} - {}",t.artist,t.title),duration_seconds:t.duration_seconds,
        provenance:json!({"position":i+1,"positionScope":"playlist","artistSource":"uploader"}),
        ..Track::default()
    }).collect();
    let title = songs[0].album.clone().unwrap();
    (
        AlbumFacts {
            title: title.clone(),
            artists: vec![songs[0].artist.clone()],
            songs,
        },
        PlaylistText {
            title,
            owner: "Archive".into(),
        },
        videos,
    )
}

#[test]
fn playlist_input_never_forwards_an_address_or_accepts_a_video() {
    assert_eq!(playlist_id(LIST).unwrap(), LIST);
    assert_eq!(
        playlist_id(&format!(
            "https://www.youtube.com/playlist?list={LIST}&si=ignore"
        ))
        .unwrap(),
        LIST
    );
    for input in [
        "http://www.youtube.com/playlist?list=PL0123456789",
        "https://example.org/playlist?list=PL0123456789",
        "https://user@www.youtube.com/playlist?list=PL0123456789",
        "https://youtube.com/watch?list=PL0123456789",
        "https://youtube.com/playlist?list=PL0123456789&list=PL9876543210",
        "https://youtube.com/playlist?list=WL",
        "PL0123456789&si=ignore",
        "PL0123456\n789",
    ] {
        assert!(playlist_id(input).is_err(), "{input}");
    }
}

#[test]
fn only_complete_ordered_editions_and_independent_matches_are_reviewable() {
    let (_dir, db) = store(vec![]);
    let (mut facts, text, mut videos) = release();
    videos.reverse();
    for (i, v) in videos.iter_mut().enumerate() {
        v.provenance["position"] = json!(i + 1);
    }
    let preview = |facts: &AlbumFacts, videos: &[Track]| {
        propose(&db, &facts.songs[0], LIST, facts, text.clone(), videos)
    };
    let result = preview(&facts, &videos).unwrap();
    assert_eq!(result.review["eligibleCount"], 5);
    assert_eq!(result.review["songs"][0]["position"], 5);
    let mut wrong = text.clone();
    wrong.title.push_str(" Deluxe");
    assert!(propose(&db, &facts.songs[0], LIST, &facts, wrong, &videos).is_err());
    let mut altered = videos.clone();
    altered[2].artist = "Namesake".into();
    altered[2].provenance["artistSource"] = json!("topic");
    assert_eq!(
        preview(&facts, &altered).unwrap().review["songs"][2]["usable"],
        false
    );
    altered[2] = videos[2].clone();
    altered[2].title = "The Fixtures - Another Song".into();
    assert_eq!(
        preview(&facts, &altered).unwrap().review["songs"][2]["usable"],
        false
    );
    altered[2] = videos[2].clone();
    altered[2].provider_id = videos[1].provider_id.clone();
    assert_eq!(
        preview(&facts, &altered).unwrap().review["songs"][2]["usable"],
        false
    );
    videos[2].duration_seconds = None;
    assert_eq!(
        preview(&facts, &videos).unwrap().review["songs"][2]["usable"],
        false
    );
    facts.songs[2].provenance["libraryAlbumSnapshot"]["complete"] = json!(false);
    assert!(preview(&facts, &videos).is_err());
    facts.songs[2].provenance["libraryAlbumSnapshot"]["complete"] = json!(true);
    facts.songs[2].provenance["albumId"] = json!("43");
    assert!(preview(&facts, &videos).is_err());
    facts.songs[2].provenance["catalog"]["albumId"] = json!("43");
    assert!(preview(&facts, &videos).is_err());
}

#[test]
fn confirmation_is_host_and_track_bound_single_use_and_only_for_failed_songs() {
    let (_dir, db) = store(vec![]);
    let (_other_dir, other) = store(vec![]);
    let (facts, text, videos) = release();
    let track = &facts.songs[0];
    let another = &facts.songs[2];
    let proposal = propose(&db, track, LIST, &facts, text, &videos).unwrap();
    let before = db.get_json_preference(DECISIONS).unwrap();
    let response = review(&db, track, proposal).unwrap();
    let token = response["review"]["reviewId"].as_str().unwrap();
    assert_eq!(db.get_json_preference(DECISIONS).unwrap(), before);
    assert!(status(&db, track).is_null());
    assert!(confirm(&other, track, LIST, token).is_err());
    assert!(confirm(&db, another, LIST, token).is_err());
    assert!(confirm(&db, track, "PL9876543210", token).is_err());
    assert!(confirm(&db, track, LIST, token).is_ok());
    assert!(confirm(&db, track, LIST, token).is_err());
    assert_eq!(status(&db, another)["eligibleCount"], 5);
    let saved = db.get_json_preference(DECISIONS).unwrap().unwrap();
    assert_eq!(clean_decisions(saved.clone()), Some(saved.clone()));
    assert!(!saved.to_string().contains("Archive"));
    assert!(remembered(&db, another).is_none());
    note_checked(&db, another);
    let chosen = remembered(&db, another).unwrap();
    assert_eq!(chosen.id, "youtube:video-00002");
    assert_eq!(album_source(&chosen).unwrap()["linked"], true);
    let mut changed = another.clone();
    changed.provenance["catalog"]["albumId"] = json!("43");
    assert!(remembered(&db, &changed).is_none());
    changed = another.clone();
    changed.track_number = Some(1);
    assert!(remembered(&db, &changed).is_none());
    assert!(unlink(&db, another, "PL9876543210").is_err());
    unlink(&db, another, LIST).unwrap();
    assert!(status(&db, track).is_null());
    assert!(!still_used(&db, another, &chosen));
}

#[test]
fn conflicting_extraction_and_refused_plays_cannot_reenter_through_the_link() {
    let (_dir, db) = store(vec![]);
    let (facts, text, videos) = release();
    let track = &facts.songs[0];
    let proposal = propose(&db, track, LIST, &facts, text.clone(), &videos).unwrap();
    let response = review(&db, track, proposal).unwrap();
    confirm(
        &db,
        track,
        LIST,
        response["review"]["reviewId"].as_str().unwrap(),
    )
    .unwrap();
    note_checked(&db, track);
    let chosen = remembered(&db, track).unwrap();
    let mut row = chosen.clone();
    row.source_metadata = Some(
        json!({"sourceMetadataOrigin":"ytDlpFullInfo","resolvedProviderId":"video-00000","artist":"The Fixtures"}),
    );
    let accepts = |row: &Candidate| {
        crate::playback_sources::album_extraction_matches(&db, track, &chosen, Some(row))
    };
    assert!(accepts(&row));
    row.source_metadata.as_mut().unwrap()["artist"] = json!("Another artist");
    assert!(!accepts(&row));
    row.source_metadata.as_mut().unwrap()["artist"] = json!("The Fixtures");
    row.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("video-00001");
    assert!(!accepts(&row));
    row.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("video-00000");
    row.duration_seconds = Some(215.);
    assert!(!accepts(&row));
    decide(&db, track, LIST, "refuse").unwrap();
    assert!(status(&db, track).is_null());
    assert!(!still_used(&db, track, &chosen));
    assert!(refused_videos(&db, track).contains(&chosen.id));
    assert!(propose(&db, track, LIST, &facts, text, &videos).is_err());
}

#[test]
fn local_edition_requires_complete_provider_ordinals_and_never_queue_order() {
    let (_dir, db) = store(vec![]);
    let (facts, _, _) = release();
    let seed = &facts.songs[0];
    for row in facts.songs.iter().skip(1).rev() {
        db.cache_track(row).unwrap();
    }
    assert!(local_album(&db, seed).is_none());
    db.cache_track(seed).unwrap();
    let local = local_album(&db, seed).unwrap();
    assert_eq!(local.songs.len(), 5);
    assert_eq!(local.songs[0].id, seed.id);
    let mut duplicate = facts.songs[1].clone();
    duplicate.id = "deezer:1234".into();
    duplicate.provider_id = "1234".into();
    db.cache_track(&duplicate).unwrap();
    assert!(local_album(&db, seed).is_none());
}

#[test]
fn a_stale_or_cancelled_review_is_inert_and_no_usable_slot_gets_no_token() {
    let (_dir, db) = store(vec![]);
    let (facts, text, mut videos) = release();
    let track = &facts.songs[0];
    let preview = |videos: &[Track]| {
        review(
            &db,
            track,
            propose(&db, track, LIST, &facts, text.clone(), videos).unwrap(),
        )
        .unwrap()
    };
    let before = db.get_json_preference(DECISIONS).unwrap();
    let cancelled = preview(&videos);
    assert!(cancelled["review"]["reviewId"].is_string());
    let token = cancelled["review"]["reviewId"].as_str().unwrap();
    pending()
        .iter_mut()
        .find(|r| r.token == token)
        .unwrap()
        .created -= Duration::from_secs(601);
    assert!(confirm(&db, track, LIST, token).is_err());
    for row in &mut videos {
        row.duration_seconds = None;
    }
    let empty = preview(&videos);
    assert_eq!(empty["review"]["eligibleCount"], 0);
    assert!(empty["review"]["reviewId"].is_null());
    assert_eq!(db.get_json_preference(DECISIONS).unwrap(), before);
}

fn approve(
    db: &Arc<Store>,
    facts: &AlbumFacts,
    text: &PlaylistText,
    videos: &[Track],
    list: &str,
) -> Binding {
    let seed = &facts.songs[0];
    let proposal = propose(db, seed, list, facts, text.clone(), videos).unwrap();
    let response = review(db, seed, proposal).unwrap();
    confirm(
        db,
        seed,
        list,
        response["review"]["reviewId"].as_str().unwrap(),
    )
    .unwrap();
    current(db, seed).unwrap()
}

fn expire_mapping(db: &Store, binding: &Binding) {
    db.set_provider_cache(CACHE, &cache_key(binding), &Value::Null, 60)
        .unwrap();
}

#[tokio::test]
async fn a_remembered_automatic_result_cannot_starve_or_change_the_approved_mapping() {
    struct Missing(Arc<tokio::sync::Notify>);
    impl AlbumLookup for Missing {
        fn album_of(&self, _: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
            self.0.notify_one();
            Box::pin(async { Ok(None) })
        }
    }
    let (_dir, db) = store(vec![]);
    let (facts, text, videos) = release();
    let track = &facts.songs[0];
    let binding = approve(&db, &facts, &text, &videos, LIST);
    let old = cached(&db, &edition(track).unwrap(), &binding).unwrap();
    let mut changed = old.source.clone();
    changed.kind = "playlist".into();
    changed.songs[0].video_id = "other-00000".into();
    let album = Album {
        title: facts.title.clone(),
        artist: track.artist.clone(),
        songs: facts
            .songs
            .iter()
            .map(|s| (s.id.clone(), s.title.clone(), s.duration_seconds))
            .collect(),
        sources: vec![
            changed,
            crate::album_fallback::tests::source("playlist", "AUTO123", &[(0, true)]),
        ],
        ..Default::default()
    };
    db.set_provider_cache(CACHE, &found_key(&db, track).unwrap(), &json!(album), 60)
        .unwrap();
    expire_mapping(&db, &binding);
    let notified = Arc::new(tokio::sync::Notify::new());
    let selected = find(
        &db,
        Arc::new(Missing(notified.clone())),
        track,
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert_eq!(selected.id, "youtube:AUTO1230000");
    // The lookup stops at Missing. No test ever requests playlist metadata.
    tokio::time::timeout(Duration::from_secs(3), notified.notified())
        .await
        .unwrap();
    let mut changed = propose(&db, track, LIST, &facts, text, &videos)
        .unwrap()
        .mapping;
    changed.source.songs[0].video_id = "other-00000".into();
    assert!(!restore(&db, track, &binding, &changed));
    assert_eq!(remembered(&db, track).unwrap().id, selected.id);
    assert!(restore(&db, track, &binding, &old));
    assert_eq!(remembered(&db, track).unwrap().id, "youtube:video-00000");
    unlink(&db, track, LIST).unwrap();
    assert!(!restore(&db, track, &binding, &old));
}

#[test]
fn refusing_a_cold_link_retains_its_approved_videos_and_edition_only() {
    let (_dir, db) = store(vec![]);
    let (facts, text, videos) = release();
    let track = &facts.songs[0];
    let binding = approve(&db, &facts, &text, &videos, LIST);
    expire_mapping(&db, &binding);
    decide(&db, track, LIST, "refuse").unwrap();
    for (i, row) in facts.songs.iter().enumerate() {
        let video = format!("youtube:video-{i:05}");
        assert!(refused_videos(&db, row).contains(&video));
        let mut other = row.clone();
        other.provenance["catalog"]["albumId"] = json!("other");
        assert!(!refused_videos(&db, &other).contains(&video));
    }
    let saved = db.get_json_preference(DECISIONS).unwrap().unwrap();
    assert_eq!(clean_decisions(saved.clone()), Some(saved));
    decide(&db, track, LIST, "clear").unwrap();
    assert!(refused_videos(&db, track).is_empty());
}

#[test]
fn a_held_play_reports_and_undoes_the_original_list_even_after_unlink_or_replacement() {
    use crate::playback_sources::ai_match::reject_source;
    for replace in [false, true] {
        let (_dir, db) = store(vec![]);
        let (facts, text, mut videos) = release();
        let track = &facts.songs[0];
        db.cache_track(track).unwrap();
        let binding = approve(&db, &facts, &text, &videos, LIST);
        note_checked(&db, track);
        let old = remembered(&db, track).unwrap();
        note_played(&db, track, &old);
        expire_mapping(&db, &binding);
        if replace {
            for (i, video) in videos.iter_mut().enumerate() {
                video.provider_id = format!("other-{i:05}");
            }
            approve(&db, &facts, &text, &videos, "PLother123456789");
        } else {
            unlink(&db, track, LIST).unwrap();
        }
        let source = reject_source(&db, &track.id, &old.id).unwrap().unwrap();
        assert_eq!(source, LIST);
        assert!(refused_videos(&db, &facts.songs[1]).contains(&"youtube:video-00001".to_owned()));
        if replace {
            assert_eq!(status(&db, track)["id"], "PLother123456789");
            assert_eq!(remembered(&db, track).unwrap().id, "youtube:other-00000");
        }
        decide(&db, track, &source, "clear").unwrap();
        assert!(refused_videos(&db, track).is_empty());
        assert!(refused_videos(&db, &facts.songs[1]).is_empty());
        assert_eq!(current(&db, track).is_some(), replace);
    }
}

#[test]
fn replacing_and_unlinking_keep_legacy_choices_and_prior_edition_vetoes() {
    let (_dir, db) = store(vec![]);
    let (facts, text, mut videos) = release();
    let track = &facts.songs[0];
    let old = Decided {
        chosen: Some("legacyChoice".into()),
        refused: vec!["legacyRefused".into()],
        ..Default::default()
    };
    save_decision(&db, album_key(track).unwrap(), old).unwrap();
    approve(&db, &facts, &text, &videos, LIST);
    decide(&db, track, LIST, "refuse").unwrap();
    for (i, video) in videos.iter_mut().enumerate() {
        video.provider_id = format!("other-{i:05}");
    }
    approve(&db, &facts, &text, &videos, "PLother123456789");
    approve(&db, &facts, &text, &videos, "PLreplaced123456");
    unlink(&db, track, "PLreplaced123456").unwrap();
    let legacy = decision_for_key(&db, &album_key(track).unwrap());
    assert_eq!(legacy.chosen.as_deref(), Some("legacyChoice"));
    assert_eq!(legacy.refused, ["legacyRefused"]);
    assert_eq!(
        decision_for_key(&db, &edition(track).unwrap()).refused,
        [LIST]
    );
}

#[test]
fn a_cold_saved_link_can_be_rejected_without_an_in_memory_receipt() {
    let (_dir, db) = store(vec![]);
    let (facts, text, videos) = release();
    let track = &facts.songs[0];
    db.cache_track(track).unwrap();
    let binding = approve(&db, &facts, &text, &videos, LIST);
    expire_mapping(&db, &binding);
    let rejected =
        crate::playback_sources::ai_match::reject_source(&db, &track.id, "youtube:video-00000")
            .unwrap();
    assert_eq!(rejected.as_deref(), Some(LIST));
    assert!(status(&db, track).is_null());
    assert!(refused_videos(&db, &facts.songs[1]).contains(&"youtube:video-00001".into()));
}

const SPOTIFY: &str = "Abcdef0123456789ABCDEF";
const OTHER: &str = "Zbcdef0123456789ABCDEF";

fn spotify_response() -> Value {
    let (facts, _, _) = release();
    let items = facts
        .songs
        .iter()
        .enumerate()
        .map(|(i, song)| {
            let id = format!("{:022}", i + 1);
            json!({
                "provider":"spotify","id":id,"trackId":id,
                "albumId":SPOTIFY,"albumUri":format!("spotify:album:{SPOTIFY}"),
                "position":i+1,"title":song.title,"artist":song.artist,
                "durationSeconds":song.duration_seconds,"available":true,
                "url":format!("https://open.spotify.com/track/{id}")
            })
        })
        .collect::<Vec<_>>();
    json!({
        "albumId":SPOTIFY,
        "album":{"id":SPOTIFY,"kind":"album","title":facts.title,
            "url":format!("https://open.spotify.com/album/{SPOTIFY}"),
            "data":{"albumId":SPOTIFY, "uri":format!("spotify:album:{SPOTIFY}"),
                "artists":facts.artists,"totalTracks":5}},
        "items":items,"rawCount":5,"total":5,"unrecognizedCount":0,"nextCursor":null
    })
}

fn spotify_page(
    response: &Value,
) -> Result<crate::remote_playlists::RemoteAlbumTracksPage, String> {
    crate::remote_playlists::RemotePlaylistService::link_album_page(
        SPOTIFY,
        "fixture".into(),
        response,
        None,
        MAX_TRACKS,
    )
}

fn spotify_proposal(db: &Store, seed: &Track) -> Proposal {
    let facts = spotify_facts(
        db,
        seed,
        SPOTIFY,
        spotify_page(&spotify_response()).unwrap(),
    )
    .unwrap();
    let (_, text, videos) = release();
    let mut proposal = propose(db, seed, LIST, &facts, text, &videos).unwrap();
    proposal.bind_spotify(SPOTIFY, &facts).unwrap();
    proposal
}

struct SpotifyPages;

#[async_trait::async_trait]
impl crate::provider_transport::ProviderTransport for SpotifyPages {
    fn provider_operations_supported(&self) -> bool {
        true
    }

    async fn provider_operation(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
    ) -> Result<Value, String> {
        assert!(crate::storage::catalog_request_is_read_only());
        assert_eq!(provider, "spotify");
        if operation == "status" {
            return Ok(json!({"accountId":"fixture"}));
        }
        assert_eq!(operation, "getAlbumTracks");
        assert_eq!(args["albumId"], SPOTIFY);
        let mut raw = spotify_response();
        raw["accountId"] = json!("fixture");
        let items = raw["items"].as_array_mut().unwrap();
        match args["cursor"].as_str() {
            None => {
                items.truncate(2);
                raw["rawCount"] = json!(2);
                raw["nextCursor"] = json!("2");
            }
            Some("2") => {
                items.drain(..2);
                raw["rawCount"] = json!(3);
            }
            _ => panic!("unexpected album cursor"),
        }
        Ok(raw)
    }

    async fn provider_operation_cancellable(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
        _: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Value, String> {
        self.provider_operation(provider, operation, args).await
    }
}

#[tokio::test]
async fn spotify_browse_rows_link_without_a_library_save_and_remain_manageable_offline() {
    let (dir, db) = store(vec![]);
    let service =
        crate::remote_playlists::RemotePlaylistService::new(db.clone(), Arc::new(SpotifyPages));
    let page = crate::storage::with_read_only_catalog_request(
        service.spotify_link_album(SPOTIFY, MAX_TRACKS),
    )
    .await
    .unwrap();
    drop(service);
    assert_eq!(page.tracks.len(), 5);
    assert!(db.get_track(&page.tracks[0].id).unwrap().is_none());
    db.cache_missing_tracks(&page.tracks).unwrap();
    let seed = &page.tracks[1];
    assert!(seed.track_number.is_none() && seed.track_total.is_none());
    assert!(matches_spotify_album(seed, SPOTIFY));
    assert!(!matches_spotify_album(seed, OTHER));
    let before = db.get_json_preference(DECISIONS).unwrap();
    let response = review(&db, seed, spotify_proposal(&db, seed)).unwrap();
    assert_eq!(response["review"]["eligibleCount"], 5);
    assert_eq!(db.get_json_preference(DECISIONS).unwrap(), before);
    let token = response["review"]["reviewId"].as_str().unwrap();
    assert!(confirm(&db, seed, LIST, token).is_err());
    assert!(confirm_for(&db, seed, LIST, token, Some(OTHER)).is_err());
    confirm_for(&db, seed, LIST, token, Some(SPOTIFY)).unwrap();
    assert!(confirm_for(&db, seed, LIST, token, Some(SPOTIFY)).is_err());
    let other = &page.tracks[2];
    assert!(remembered(&db, other).is_none());
    note_checked(&db, other);
    let chosen = remembered(&db, other).unwrap();
    assert_eq!(chosen.id, "youtube:video-00002");
    let mut changed = other.clone();
    changed.provenance["position"] = json!(4);
    changed.provenance["remoteEntryId"] = json!(format!("album_{SPOTIFY}_3"));
    assert!(!still_used(&db, &changed, &chosen));
    let binding = current(&db, other).unwrap();
    expire_mapping(&db, &binding);
    assert!(remembered(&db, other).is_none());
    let exact = spotify_proposal(&db, other).mapping;
    assert!(restore(&db, other, &binding, &exact));
    assert!(still_used(&db, other, &chosen));
    expire_mapping(&db, &binding);
    drop(db);
    let db = crate::test_support::open_store(&dir.path().join("s.sqlite")).unwrap();
    let local = db.get_track(&other.id).unwrap().unwrap();
    assert!(matches_spotify_album(&local, SPOTIFY));
    assert_eq!(status(&db, &local)["id"], LIST);
    unlink(&db, &local, LIST).unwrap();
    assert!(status(&db, &local).is_null());
    assert!(!restore(&db, &local, &binding, &exact));
}

#[test]
fn spotify_link_rejects_ambiguous_or_incomplete_source_positions_and_cached_collisions() {
    for (path, value) in [
        ("/total", json!(4)),
        ("/rawCount", json!(4)),
        ("/unrecognizedCount", json!(1)),
        ("/nextCursor", json!("5")),
        ("/albumId", json!(OTHER)),
        ("/items/1/albumId", json!(OTHER)),
        ("/items/1/position", json!(1)),
        ("/items/1/position", Value::Null),
        ("/items/1/id", json!(OTHER)),
        ("/album/data/totalTracks", Value::Null),
    ] {
        let mut raw = spotify_response();
        *raw.pointer_mut(path).unwrap() = value;
        assert!(spotify_page(&raw).is_err(), "{path}");
    }
    let mut raw = spotify_response();
    raw["items"][1].as_object_mut().unwrap().remove("position");
    assert!(spotify_page(&raw).is_err());
    let (_dir, db) = store(vec![]);
    let page = spotify_page(&spotify_response()).unwrap();
    let seed = &page.tracks[0];
    db.cache_missing_tracks(&page.tracks[..4]).unwrap();
    assert!(spotify_facts(&db, seed, SPOTIFY, page.clone()).is_err());
    let mut conflict = page.tracks[4].clone();
    conflict.provenance["albumId"] = json!(OTHER);
    conflict.provenance["remoteEntryId"] = json!(format!("album_{OTHER}_4"));
    db.cache_track(&conflict).unwrap();
    db.cache_missing_tracks(&page.tracks).unwrap();
    assert!(spotify_facts(&db, seed, SPOTIFY, page.clone()).is_err());
    db.cache_track(&page.tracks[4]).unwrap();
    let mut repeated = page.clone();
    repeated.tracks[2] = repeated.tracks[1].clone();
    assert!(spotify_facts(&db, seed, SPOTIFY, repeated).is_err());
    let mut switched = page.clone();
    switched.tracks.swap(1, 2);
    assert!(spotify_facts(&db, seed, SPOTIFY, switched).is_err());
    assert!(spotify_facts(&db, seed, OTHER, page.clone()).is_err());
}

#[test]
fn spotify_review_expires_on_restore_and_metadata_only_changes_to_any_slot() {
    let (_dir, db) = store(vec![]);
    let page = spotify_page(&spotify_response()).unwrap();
    db.cache_missing_tracks(&page.tracks).unwrap();
    let seed = &page.tracks[1];
    let preview = || {
        review(&db, seed, spotify_proposal(&db, seed)).unwrap()["review"]["reviewId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let token = preview();
    let permit = db.try_restore_permit().unwrap();
    db.with_restore_connection(&permit, |_| Ok(())).unwrap();
    drop(permit);
    assert!(confirm_for(&db, seed, LIST, &token, Some(SPOTIFY)).is_err());
    let token = preview();
    let mut changed = page.tracks[4].clone();
    changed.provenance["positionScope"] = json!("playlist");
    db.cache_track(&changed).unwrap();
    assert!(confirm_for(&db, seed, LIST, &token, Some(SPOTIFY)).is_err());
    db.cache_track(&page.tracks[4]).unwrap();
    let token = preview();
    let mut changed = page.tracks[3].clone();
    changed.title.push_str(" (live)");
    db.cache_track(&changed).unwrap();
    assert!(confirm_for(&db, seed, LIST, &token, Some(SPOTIFY)).is_err());
    assert!(status(&db, seed).is_null());
}
