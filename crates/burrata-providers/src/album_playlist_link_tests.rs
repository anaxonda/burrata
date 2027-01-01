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
