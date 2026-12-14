//! Spotify catalog reads (search, tracks, credits, artists, albums) and public-profile playlist
//! listing, over the same token and persisted-query client as playlists. Output shapes match
//! what the Node worker returned so the app's matching code is unchanged.
use crate::spotify_read::{
    catalog_count, changed, first, get, images, is_id22, last_segment, number, spotify_playlist,
    spotify_track, unsupported, urlencode, ReadError, SpotifyReader,
};
use serde_json::{json, Map, Value};

fn s(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

fn count(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Null => None,
        Value::String(t) if t.is_empty() => None,
        v => number(Some(v))
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u64),
    }
}

fn spotify_artist(data: &Value) -> Option<Value> {
    let id = first(&[
        last_segment(data.get("uri")).map(Value::from).as_ref(),
        last_segment(data.get("_uri")).map(Value::from).as_ref(),
        data.get("id"),
    ])
    .and_then(Value::as_str)
    .map(str::to_owned)?;
    let title = first(&[get(data, &["profile", "name"]), data.get("name")])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let followers = first(&[
        get(data, &["followers", "total"]),
        get(data, &["stats", "followers", "total"]),
        get(data, &["stats", "followers"]),
    ])
    .and_then(|v| number(Some(v)));
    Some(json!({
        "id": id, "kind": "artist", "title": title, "subtitle": "Artist",
        "url": format!("https://open.spotify.com/artist/{id}"),
        "artworkUrl": images(get(data, &["visuals", "avatarImage"]).or_else(|| data.get("avatar")).or_else(|| data.get("images"))),
        "data": {"provider": "spotify", "artistId": id, "name": title, "uri": format!("spotify:artist:{id}"),
                 "genres": data.get("genres").cloned().unwrap_or_else(|| json!([])),
                 "popularity": data.get("popularity").filter(|v| v.is_number()).cloned().unwrap_or(Value::Null),
                 "followers": followers.filter(|f| f.is_finite() && *f >= 0.0).map(|f| json!(f as u64)).unwrap_or(Value::Null)},
    }))
}

fn spotify_album(data: &Value) -> Option<Value> {
    let id = first(&[
        last_segment(data.get("uri")).map(Value::from).as_ref(),
        last_segment(data.get("_uri")).map(Value::from).as_ref(),
        data.get("id"),
    ])
    .and_then(Value::as_str)
    .map(str::to_owned)?;
    let source: Vec<Value> = match data.get("artists") {
        Some(Value::Array(a)) => a.clone(),
        Some(v) => v
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let artists: Vec<String> = source
        .iter()
        .filter_map(|x| {
            first(&[get(x, &["profile", "name"]), x.get("name")])
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    let title = data
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let total_tracks = count(first(&[
        data.get("total_tracks"),
        get(data, &["tracksV2", "totalCount"]),
        get(data, &["tracks", "total"]),
        get(data, &["tracks", "totalCount"]),
    ]));
    let release_date = data
        .get("release_date")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            get(data, &["date", "isoString"])
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let release_year = data
        .get("release_date")
        .and_then(Value::as_str)
        .map(|d| d.chars().take(4).collect::<String>())
        .map(Value::from)
        .or_else(|| get(data, &["date", "year"]).cloned())
        .unwrap_or(Value::Null);
    let mut album = json!({
        "provider": "spotify", "albumId": id, "name": title, "artists": artists,
        "releaseDate": release_date, "releaseYear": release_year,
        "totalTracks": total_tracks,
        "albumType": first(&[data.get("album_type"), data.get("type")]).cloned().unwrap_or(Value::Null),
        "uri": format!("spotify:album:{id}"),
    });
    if let Some(plays) = catalog_count(first(&[
        data.get("playcount"),
        data.get("playCount"),
        data.get("plays"),
    ])) {
        album["plays"] = json!(plays);
    }
    let label = data
        .get("label")
        .and_then(|l| l.as_str().or_else(|| l.get("name").and_then(Value::as_str)));
    if let Some(label) = label
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.len() <= 256)
    {
        album["label"] = json!(label);
    }
    let codes: Vec<String> = [
        get(data, &["external_ids", "upc"]),
        get(data, &["external_ids", "ean"]),
        get(data, &["externalIds", "upc"]),
        get(data, &["externalIds", "ean"]),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .filter(|c| {
        (c.len() == 8 || (12..=14).contains(&c.len())) && c.bytes().all(|b| b.is_ascii_digit())
    })
    .map(str::to_owned)
    .collect();
    if !codes.is_empty() {
        let mut unique: Vec<String> = Vec::new();
        for c in codes {
            if !unique.contains(&c) {
                unique.push(c);
            }
        }
        album["productCodes"] = json!(unique);
    }
    Some(json!({
        "id": id, "kind": "album", "title": title, "subtitle": artists.join(", "),
        "url": format!("https://open.spotify.com/album/{id}"),
        "artworkUrl": images(data.get("coverArt").or_else(|| data.get("images"))),
        "data": album,
    }))
}

fn cursor_offset(cursor: Option<&str>, max: u64, what: &str) -> Result<u64, ReadError> {
    let raw = cursor.unwrap_or("0");
    let ok = raw == "0"
        || (raw.len() <= 6 && !raw.starts_with('0') && raw.bytes().all(|b| b.is_ascii_digit()));
    raw.parse::<u64>()
        .ok()
        .filter(|n| ok && *n <= max)
        .ok_or_else(|| unsupported(what))
}

fn checked_union<'a>(
    body: &'a Value,
    key: &str,
    id: &str,
    kind: &str,
    identity_required: bool,
) -> Result<&'a Value, ReadError> {
    let entity = body.pointer(&format!("/data/{key}"));
    if entity
        .and_then(|e| e.get("__typename"))
        .and_then(Value::as_str)
        == Some("NotFound")
    {
        let code = if kind == "artist" {
            "ARTIST_NOT_FOUND"
        } else {
            "ALBUM_NOT_FOUND"
        };
        return Err(ReadError {
            code,
            message: format!("Spotify {kind} was not found."),
        });
    }
    let wanted = format!("{}{}", kind[..1].to_uppercase(), &kind[1..]);
    let entity = entity
        .filter(|e| e.get("__typename").and_then(Value::as_str) == Some(wanted.as_str()))
        .ok_or_else(|| changed(&format!("Spotify {kind} response was not recognized.")))?;
    let uri = first(&[entity.get("uri"), entity.get("_uri")]).and_then(Value::as_str);
    let from_uri = uri.map(|u| u.rsplit(':').next().unwrap_or("").to_owned());
    let from_alt = last_segment(entity.get("_uri"));
    let returned: Option<String> = from_uri
        .filter(|v| !v.is_empty())
        .or(from_alt.filter(|v| !v.is_empty()))
        .or_else(|| {
            s(entity.get("id"))
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        });
    let different = || {
        changed(&format!(
            "Spotify returned a different {kind} than requested."
        ))
    };
    if returned.as_deref().is_some_and(|r| r != id)
        || uri.is_some_and(|u| u != format!("spotify:{kind}:{id}"))
    {
        return Err(different());
    }
    if identity_required && returned.is_none() {
        return Err(changed(&format!("Spotify {kind} identity was missing.")));
    }
    Ok(entity)
}

fn control(value: &str) -> bool {
    value.chars().any(|c| c.is_control())
}

impl SpotifyReader<'_> {
    pub async fn get_track(&self, track_id: &str) -> Result<Value, ReadError> {
        if !is_id22(track_id) {
            return Err(unsupported("Spotify track ID is invalid."));
        }
        let (account, token) = self.account_and_token().await?;
        let body = self
            .catalog(
                &token,
                &format!("https://api.spotify.com/v1/tracks/{}", urlencode(track_id)),
            )
            .await?;
        if body.get("id").and_then(Value::as_str) != Some(track_id) {
            return Err(changed(
                "Spotify returned a different track than requested.",
            ));
        }
        let uri = body.get("uri").and_then(Value::as_str);
        let track = spotify_track(&body, None, uri)?
            .ok_or_else(|| changed("Spotify track response was not recognized."))?;
        Ok(json!({"accountId": account, "items": [{
            "id": track["trackId"], "kind": "track", "title": track["title"], "subtitle": track["artist"],
            "url": track["url"], "artworkUrl": track["artworkUrl"],
            "data": merge(&track, json!({"id": track["trackId"], "provider": "spotify"})),
        }]}))
    }

    pub async fn get_artist(&self, artist_id: &str) -> Result<Value, ReadError> {
        if !is_id22(artist_id) {
            return Err(unsupported("Spotify artist ID is invalid."));
        }
        let (account, token) = self.account_and_token().await?;
        let body = self
            .verifier
            .graphql(
                self.http,
                &token,
                "queryArtistMinimal",
                json!({"uri": format!("spotify:artist:{artist_id}")}),
                self.now_ms,
            )
            .await?;
        let raw = checked_union(&body, "artistUnion", artist_id, "artist", true)?;
        let artist = spotify_artist(raw)
            .filter(|a| {
                a["id"] == json!(artist_id) && a["title"].as_str().is_some_and(|t| !t.is_empty())
            })
            .ok_or_else(|| changed("Spotify artist response was not recognized."))?;
        Ok(json!({"accountId": account, "artist": artist}))
    }

    pub async fn get_artist_albums(
        &self,
        artist_id: &str,
        limit: Option<f64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        if !is_id22(artist_id) {
            return Err(unsupported("Spotify artist ID is invalid."));
        }
        let limit = limit
            .filter(|l| l.is_finite() && *l > 0.0)
            .map_or(20, |l| (l.floor() as u64).min(20));
        let offset = cursor_offset(cursor, 100_000, "Spotify artist release cursor is invalid.")?;
        let (account, token) = self.account_and_token().await?;
        let body = self.verifier.graphql(self.http, &token, "queryArtistDiscographyAll", json!({"uri": format!("spotify:artist:{artist_id}"), "offset": offset, "limit": limit, "order": "DATE_DESC"}), self.now_ms).await?;
        let raw = checked_union(&body, "artistUnion", artist_id, "artist", false)?;
        let discography = get(raw, &["discography", "all"])
            .filter(|d| d.get("items").is_some_and(Value::is_array))
            .ok_or_else(|| changed("Spotify artist release response was not recognized."))?;
        let total = count(discography.get("totalCount"));
        let raw_items = discography["items"].as_array().cloned().unwrap_or_default();
        let (mut items, mut unrecognized) = (Vec::new(), 0u64);
        for group in &raw_items {
            let release = get(group, &["releases", "items"])
                .and_then(Value::as_array)
                .and_then(|a| a.first());
            let Some(release) = release else {
                unrecognized += 1;
                continue;
            };
            let uri = first(&[release.get("uri"), release.get("_uri")]).and_then(Value::as_str);
            if uri.is_some_and(|u| !u.strip_prefix("spotify:album:").is_some_and(is_id22)) {
                unrecognized += 1;
                continue;
            }
            let release_id = uri
                .and_then(|u| u.strip_prefix("spotify:album:"))
                .map(str::to_owned)
                .or_else(|| s(release.get("id")).map(str::to_owned));
            match (spotify_album(release), release_id) {
                (Some(album), Some(rid)) if is_id22(&rid) && album["id"] == json!(rid) => {
                    items.push(album)
                }
                _ => unrecognized += 1,
            }
        }
        let consumed = raw_items.len() as u64;
        let more = match total {
            None => consumed >= limit,
            Some(t) => offset + consumed < t,
        };
        Ok(
            json!({"accountId": account, "artistId": artist_id, "items": items, "total": total,
            "nextCursor": (consumed > 0 && more).then(|| (offset + consumed).to_string()), "unrecognizedCount": unrecognized}),
        )
    }

    pub async fn get_album(&self, album_id: &str) -> Result<Value, ReadError> {
        if !is_id22(album_id) {
            return Err(unsupported("Spotify album ID is invalid."));
        }
        let (account, token) = self.account_and_token().await?;
        let body = self.verifier.graphql(self.http, &token, "getAlbum", json!({"uri": format!("spotify:album:{album_id}"), "locale": "", "offset": 0, "limit": 50}), self.now_ms).await?;
        let raw = checked_union(&body, "albumUnion", album_id, "album", true)?;
        let album = spotify_album(raw)
            .filter(|a| a["id"] == json!(album_id))
            .ok_or_else(|| changed("Spotify album response was not recognized."))?;
        Ok(json!({"accountId": account, "album": album}))
    }

    pub async fn get_album_tracks(
        &self,
        album_id: &str,
        limit: Option<f64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        if !is_id22(album_id) {
            return Err(unsupported("Spotify album ID is invalid."));
        }
        let limit = limit
            .filter(|l| l.is_finite() && *l > 0.0)
            .map_or(30, |l| (l.floor() as u64).min(50));
        let offset = cursor_offset(cursor, 100_000, "Spotify album track cursor is invalid.")?;
        let (account, token) = self.account_and_token().await?;
        let body = self.verifier.graphql(self.http, &token, "getAlbum", json!({"uri": format!("spotify:album:{album_id}"), "locale": "", "offset": offset, "limit": limit}), self.now_ms).await?;
        let raw = checked_union(&body, "albumUnion", album_id, "album", true)?;
        let tracks = raw
            .get("tracksV2")
            .filter(|t| t.get("items").is_some_and(Value::is_array))
            .ok_or_else(|| changed("Spotify album track response was not recognized."))?;
        let rows = tracks["items"].as_array().cloned().unwrap_or_default();
        let (mut items, mut unrecognized) = (Vec::new(), 0u64);
        for (index, wrapper) in rows.iter().enumerate() {
            let Some(data) = wrapper
                .get("track")
                .filter(|d| d.get("__typename").and_then(Value::as_str) != Some("NotFound"))
            else {
                unrecognized += 1;
                continue;
            };
            let uri = first(&[data.get("uri"), data.get("_uri")]).and_then(Value::as_str);
            let id = uri
                .and_then(|u| u.strip_prefix("spotify:track:"))
                .filter(|i| is_id22(i))
                .map(str::to_owned)
                .or_else(|| s(data.get("id")).map(str::to_owned));
            let Some(id) = id.filter(|i| is_id22(i)) else {
                unrecognized += 1;
                continue;
            };
            let mut with_id = data.clone();
            with_id["id"] = json!(id);
            let track_uri = uri
                .map(str::to_owned)
                .unwrap_or_else(|| format!("spotify:track:{id}"));
            let Some(mut track) = spotify_track(&with_id, None, Some(&track_uri))? else {
                unrecognized += 1;
                continue;
            };
            if track["trackId"] != json!(id) {
                unrecognized += 1;
                continue;
            }
            if let Some(v) = s(data.get("version"))
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.len() <= 256)
            {
                track["version"] = json!(v);
            }
            let linked = get(data, &["relinkingInformation", "linkedTrack"])
                .filter(|l| l.get("__typename").and_then(Value::as_str) == Some("Track"))
                .and_then(|l| l.get("uri"))
                .cloned()
                .filter(|u| !u.is_null() && u.as_str() != Some(""));
            let extra = json!({
                "provider": "spotify", "id": id, "albumId": album_id, "albumUri": format!("spotify:album:{album_id}"),
                "position": offset + index as u64 + 1,
                "discNumber": count(data.get("discNumber")), "trackNumber": count(data.get("trackNumber")),
                "durationMilliseconds": count(get(data, &["duration", "totalMilliseconds"])),
                "isPlayable": get(data, &["playability", "playable"]).and_then(Value::as_bool),
                "isExplicit": get(data, &["contentRating", "label"]).and_then(Value::as_str) == Some("EXPLICIT"),
                "contentRating": get(data, &["contentRating", "label"]).cloned().unwrap_or(Value::Null),
                "isSaved": data.get("saved").and_then(Value::as_bool),
                "linkedUri": linked.unwrap_or(Value::Null),
                "hasAssociatedVideo": count(get(data, &["associationsV3", "videoAssociations", "totalCount"])).unwrap_or(0) > 0,
            });
            items.push(merge(&track, extra));
        }
        let total = count(tracks.get("totalCount"));
        let consumed = rows.len() as u64;
        let more = match total {
            None => consumed >= limit,
            Some(t) => offset + consumed < t,
        };
        let mut out = json!({"accountId": account, "albumId": album_id, "album": spotify_album(raw), "items": items, "total": total,
            "nextCursor": (consumed > 0 && more).then(|| (offset + consumed).to_string()),
            "reportedTotal": catalog_count(tracks.get("totalCount")), "rawCount": consumed, "unrecognizedCount": unrecognized});
        if offset >= 50 {
            out["pagingQualification"] = json!("experimental-offset");
        }
        Ok(out)
    }

    pub async fn get_artist_tracks(
        &self,
        artist_id: &str,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        if !is_id22(artist_id) {
            return Err(unsupported("Spotify artist ID is invalid."));
        }
        let offset = cursor_offset(cursor, 100_000, "Spotify artist track cursor is invalid.")?;
        let limit = 30u64;
        let list_uri =
            format!("spotify:list:popular-release-segments-main-roles:artist_{artist_id}");
        let (account, token) = self.account_and_token().await?;
        let body = self
            .verifier
            .graphql(
                self.http,
                &token,
                "getListsContents",
                json!({"uris": [list_uri], "offset": offset, "limit": limit}),
                self.now_ms,
            )
            .await?;
        let lists = body
            .pointer("/data/lists")
            .and_then(Value::as_array)
            .filter(|l| {
                l.len() == 1
                    && l[0].get("__typename").and_then(Value::as_str) == Some("List")
                    && l[0]
                        .get("uri")
                        .is_none_or(|u| u.as_str() == Some(list_uri.as_str()))
            });
        let lists =
            lists.ok_or_else(|| changed("Spotify returned a different artist track list."))?;
        let list = lists[0]
            .get("items")
            .filter(|l| {
                l.get("items")
                    .and_then(Value::as_array)
                    .is_some_and(|i| i.len() as u64 <= limit)
            })
            .ok_or_else(|| changed("Spotify artist track page was not recognized."))?;
        let rows = list["items"].as_array().cloned().unwrap_or_default();
        let total = match list.get("totalCount") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                number(Some(v))
                    .filter(|n| *n >= 0.0 && n.fract() == 0.0 && *n <= 100_000.0)
                    .ok_or_else(|| changed("Spotify artist track count was invalid."))?
                    as u64,
            ),
        };
        if total.is_some_and(|t| offset + rows.len() as u64 > t) {
            return Err(changed(
                "Spotify artist track page exceeded its reported count.",
            ));
        }
        let mut items = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let wrapper = row.get("entity");
            let data = wrapper.and_then(|w| w.get("data"));
            let uri = wrapper.and_then(|w| s(w.get("_uri")));
            let id = uri
                .and_then(|u| u.strip_prefix("spotify:track:"))
                .filter(|i| is_id22(i));
            let (Some(wrapper), Some(data), Some(id)) = (wrapper, data, id) else {
                return Err(changed("Spotify artist track identity was not recognized."));
            };
            if wrapper.get("__typename").and_then(Value::as_str) != Some("EntityResponseWrapper")
                || data.get("__typename").and_then(Value::as_str) != Some("Entity")
                || get(data, &["entityTypeTrait", "__typename"]).and_then(Value::as_str)
                    != Some("EntityTypeTrait")
                || get(data, &["entityTypeTrait", "type"]).and_then(Value::as_str)
                    != Some("ENTITY_TYPE_TRACK")
                || data
                    .get("uri")
                    .is_some_and(|u| !u.is_null() && u.as_str() != uri)
            {
                return Err(changed("Spotify artist track identity was not recognized."));
            }
            let identity = data
                .get("identityTrait")
                .filter(|i| i.get("__typename").and_then(Value::as_str) == Some("IdentityTrait"));
            let name = identity
                .and_then(|i| s(i.get("name")))
                .map(str::trim)
                .filter(|n| !n.is_empty());
            let contributors = identity
                .and_then(|i| get(i, &["contributors", "items"]))
                .and_then(Value::as_array);
            let (Some(identity), Some(name), Some(contributors)) = (identity, name, contributors)
            else {
                return Err(changed("Spotify artist track metadata was not recognized."));
            };
            if contributors.iter().any(|c| {
                s(c.get("name")).is_none()
                    || c.get("uri").is_some_and(|u| {
                        !u.is_null()
                            && !u
                                .as_str()
                                .and_then(|u| u.strip_prefix("spotify:artist:"))
                                .is_some_and(is_id22)
                    })
            }) {
                return Err(changed(
                    "Spotify artist track contributors were not recognized.",
                ));
            }
            let artist = contributors
                .iter()
                .filter_map(|c| s(c.get("name")).map(str::trim).filter(|n| !n.is_empty()))
                .collect::<Vec<_>>()
                .join(", ");
            let experience = data.get("consumptionExperienceTrait").filter(|e| {
                e.get("__typename").and_then(Value::as_str) == Some("ConsumptionExperienceTrait")
            });
            let duration = experience.and_then(|e| e.get("duration"));
            let duration_seconds = duration.and_then(|d| {
                let secs = d.get("seconds");
                let nanos = d.get("nanoSeconds");
                if secs.is_none_or(Value::is_null) && nanos.is_none_or(Value::is_null) {
                    return None;
                }
                let sv = if secs.is_none_or(Value::is_null) {
                    0.0
                } else {
                    number(secs)?
                };
                let nv = if nanos.is_none_or(Value::is_null) {
                    0.0
                } else {
                    number(nanos)?
                };
                (sv >= 0.0
                    && sv.fract() == 0.0
                    && nv >= 0.0
                    && nv.fract() == 0.0
                    && nv < 1e9
                    && sv + nv / 1e9 > 0.0)
                    .then_some(sv + nv / 1e9)
            });
            let artwork = get(
                data,
                &["visualIdentityTrait", "squareCoverImage", "image", "data"],
            )
            .filter(|i| i.get("__typename").and_then(Value::as_str) == Some("ImageV2"))
            .and_then(|i| images(i.get("sources")))
            .filter(|u| {
                u.starts_with("https://") && !u.split('/').nth(2).unwrap_or("").contains('@')
            });
            let parent = identity.get("contentHierarchyParent");
            let parent_uris: Vec<&str> = [
                parent.and_then(|p| p.get("uri")),
                parent.and_then(|p| p.get("_uri")),
            ]
            .into_iter()
            .flatten()
            .filter(|v| !v.is_null())
            .filter_map(Value::as_str)
            .collect();
            let parent_ids: Vec<&str> = parent_uris
                .iter()
                .filter_map(|u| u.strip_prefix("spotify:album:"))
                .filter(|i| is_id22(i))
                .collect();
            if parent_ids.len() > 1 && parent_ids.iter().any(|i| *i != parent_ids[0]) {
                return Err(changed("Spotify returned conflicting album identities."));
            }
            let parent_album = (!parent_uris.is_empty() && parent_ids.len() == parent_uris.len())
                .then(|| parent_ids[0]);
            let album = parent_album
                .filter(|_| {
                    parent.is_some_and(|p| {
                        get(p, &["identityTrait", "__typename"]).and_then(Value::as_str)
                            == Some("IdentityTrait")
                    })
                })
                .and_then(|_| parent.and_then(|p| s(get(p, &["identityTrait", "name"]))))
                .unwrap_or("");
            let mut context = Map::new();
            if let Some(pid) = parent_album {
                context.insert("albumId".into(), json!(pid));
                context.insert("albumUri".into(), json!(format!("spotify:album:{pid}")));
            }
            let ordinal = |v: Option<&Value>| {
                v.and_then(Value::as_u64)
                    .filter(|n| (1..=10_000).contains(n))
            };
            if let Some(n) = ordinal(data.get("trackNumber")) {
                context.insert("trackNumber".into(), json!(n));
            }
            if let Some(n) = ordinal(data.get("discNumber")) {
                context.insert("discNumber".into(), json!(n));
            }
            if let Some(isrc) = s(get(data, &["externalIds", "isrc"]).or_else(|| data.get("isrc")))
                .filter(|i| i.len() == 12 && i.bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                context.insert("isrc".into(), json!(isrc.to_uppercase()));
            }
            let release = parent_album
                .and_then(|_| {
                    parent.and_then(|p| {
                        get(p, &["date", "isoString"]).or_else(|| get(p, &["date", "year"]))
                    })
                })
                .and_then(Value::as_str);
            if let Some(d) = release.filter(|d| d.len() == 4 || d.len() == 10) {
                context.insert("releaseDate".into(), json!(d));
            }
            let mut item = json!({
                "entryId": row.get("uid").and_then(Value::as_str).filter(|u| u.len() <= 180),
                "trackId": id, "title": name, "artist": artist, "album": album, "durationSeconds": duration_seconds,
                "url": format!("https://open.spotify.com/track/{id}"), "artworkUrl": artwork,
                "available": !artist.is_empty(), "position": offset + index as u64 + 1,
            });
            if !context.is_empty() {
                item["recordingContext"] = Value::Object(context);
            }
            if let Some(plays) = catalog_count(first(&[
                data.get("playcount"),
                data.get("playCount"),
                data.get("plays"),
            ])) {
                item["plays"] = json!(plays);
            }
            items.push(item);
        }
        let next_offset = offset + items.len() as u64;
        let more = match total {
            None => items.len() as u64 == limit,
            Some(t) => next_offset < t,
        };
        Ok(
            json!({"accountId": account, "artistId": artist_id, "items": items, "total": total,
            "nextCursor": (!items.is_empty() && more && next_offset <= 100_000).then(|| next_offset.to_string())}),
        )
    }

    /// Track credits for one recording, bound to the exact track id, title, duration and artists
    /// the caller expects. Any echo that disagrees is a refusal.
    pub async fn get_track_credits(&self, args: &Value) -> Result<Value, ReadError> {
        let invalid = || unsupported("Spotify track-credit request is invalid.");
        let obj = args
            .as_object()
            .filter(|o| o.len() == 5)
            .ok_or_else(invalid)?;
        let track_id = s(obj.get("trackId")).unwrap_or("");
        let title = s(obj.get("trackTitle")).unwrap_or("");
        let main_artist = s(obj.get("mainArtistId")).unwrap_or("");
        let duration = obj
            .get("durationMilliseconds")
            .and_then(Value::as_u64)
            .filter(|d| (1..=86_400_000).contains(d))
            .ok_or_else(invalid)?;
        let artist_ids: Vec<&str> = obj
            .get("artistIds")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?
            .iter()
            .map(|v| v.as_str().ok_or_else(invalid))
            .collect::<Result<_, _>>()?;
        if !is_id22(track_id)
            || title.trim().is_empty()
            || title.len() > 512
            || control(title)
            || !is_id22(main_artist)
            || artist_ids.is_empty()
            || artist_ids.len() > 64
            || artist_ids[0] != main_artist
            || !artist_ids.iter().all(|i| is_id22(i))
            || artist_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != artist_ids.len()
        {
            return Err(invalid());
        }
        let (account, token) = self.account_and_token().await?;
        let track_uri = format!("spotify:track:{track_id}");
        let artist_uri = format!("spotify:artist:{main_artist}");
        let (page_limit, max_rows, max_pages) = (64u64, 128u64, 2u32);
        let mut rows: Vec<Value> = Vec::new();
        let mut seen_rows = std::collections::HashSet::new();
        let mut seen_pages = std::collections::HashSet::new();
        let (mut offset, mut pages, mut terminal, mut status, mut total) =
            (0u64, 0u32, false, "unknown", None::<u64>);
        while pages < max_pages {
            let body = self.verifier.graphql(self.http, &token, "queryNpvArtist", json!({"artistUri": artist_uri, "trackUri": track_uri, "contributorsLimit": page_limit, "contributorsOffset": offset, "enableRelatedVideos": false, "enableRelatedAudioTracks": false}), self.now_ms).await?;
            let track = body
                .pointer("/data/trackUnion")
                .filter(|t| t.get("__typename").and_then(Value::as_str) == Some("Track"))
                .ok_or_else(|| changed("Spotify track-credit response was not a Track."))?;
            let echoed: Vec<&Value> = [track.get("uri"), track.get("_uri")]
                .into_iter()
                .flatten()
                .filter(|v| !v.is_null())
                .collect();
            if echoed
                .iter()
                .any(|v| v.as_str() != Some(track_uri.as_str()))
                || track
                    .get("id")
                    .is_some_and(|i| !i.is_null() && i.as_str() != Some(track_id))
            {
                return Err(changed(
                    "Spotify returned a different track-credit identity.",
                ));
            }
            if let Some(t) = track
                .get("name")
                .or_else(|| get(track, &["identityTrait", "name"]))
                .filter(|t| !t.is_null())
            {
                if t.as_str() != Some(title) {
                    return Err(changed(
                        "Spotify returned a conflicting track-credit title.",
                    ));
                }
            }
            if let Some(d) = track
                .get("durationMilliseconds")
                .or_else(|| get(track, &["duration", "totalMilliseconds"]))
                .or_else(|| track.get("duration"))
                .filter(|d| !d.is_null())
            {
                if d.as_u64() != Some(duration) {
                    return Err(changed(
                        "Spotify returned a conflicting track-credit duration.",
                    ));
                }
            }
            if let Some(items) = get(track, &["artists", "items"]).and_then(Value::as_array) {
                let ids: Vec<&str> = items
                    .iter()
                    .map(|i| {
                        s(i.get("uri"))
                            .and_then(|u| u.strip_prefix("spotify:artist:"))
                            .filter(|x| is_id22(x))
                            .unwrap_or("")
                    })
                    .collect();
                if ids != artist_ids {
                    return Err(changed(
                        "Spotify returned conflicting track-credit artists.",
                    ));
                }
            }
            let contributors = get(track, &["creditsTrait", "contributors"]);
            let items = contributors
                .and_then(|c| c.get("items"))
                .and_then(Value::as_array)
                .filter(|i| i.len() as u64 <= page_limit && offset + i.len() as u64 <= max_rows)
                .ok_or_else(|| changed("Spotify track-credit rows were absent or malformed."))?;
            let signature = Value::Array(items.clone()).to_string();
            if !seen_pages.insert(signature) {
                return Err(changed("Spotify repeated a track-credit page."));
            }
            let page_total = match contributors.and_then(|c| c.get("totalCount")) {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .or_else(|| {
                            v.as_str()
                                .filter(|t| {
                                    *t == "0"
                                        || (!t.starts_with('0')
                                            && t.bytes().all(|b| b.is_ascii_digit()))
                                })
                                .and_then(|t| t.parse().ok())
                        })
                        .ok_or_else(|| {
                            changed("Spotify track-credit pagination metadata was malformed.")
                        })?,
                ),
            };
            if let Some(pt) = page_total {
                if pt < offset + items.len() as u64 || pt > 10_000 || total.is_some_and(|t| t != pt)
                {
                    return Err(changed(
                        "Spotify track-credit pagination metadata was malformed.",
                    ));
                }
                total = Some(pt);
            }
            pages += 1;
            if items.is_empty() {
                if total.is_some_and(|t| offset != t) {
                    return Err(changed(
                        "Spotify track-credit count did not match its terminal page.",
                    ));
                }
                terminal = true;
                status = "terminal";
                break;
            }
            for item in items {
                let name = s(item.get("name")).map(str::trim).unwrap_or("");
                let role = s(item.get("role")).map(str::trim).unwrap_or("");
                let group = s(get(item, &["roleGroup", "name"]))
                    .map(str::trim)
                    .unwrap_or("");
                let uri = s(item.get("uri"))
                    .filter(|u| u.strip_prefix("spotify:artist:").is_some_and(is_id22));
                if name.is_empty()
                    || name.len() > 512
                    || control(name)
                    || role.is_empty()
                    || role.len() > 128
                    || control(role)
                    || group.is_empty()
                    || group.len() > 128
                    || control(group)
                    || item.get("uri").is_some_and(|u| !u.is_null()) && uri.is_none()
                {
                    return Err(changed("Spotify track-credit rows were malformed."));
                }
                if !seen_rows.insert(json!([name, role, group, uri]).to_string()) {
                    return Err(changed("Spotify repeated a track-credit row."));
                }
                rows.push(
                    json!({"name": name, "role": role, "roleGroup": group, "artistUri": uri}),
                );
            }
            offset += items.len() as u64;
            if total.is_some_and(|t| offset == t) {
                terminal = true;
                status = "terminal";
                break;
            }
            if offset >= max_rows {
                status = "bounded";
                break;
            }
        }
        if !terminal && status == "unknown" {
            status = "bounded";
        }
        let pick = |group: &str| -> Vec<Value> {
            rows.iter()
                .filter(|r| {
                    r["roleGroup"]
                        .as_str()
                        .is_some_and(|g| g.eq_ignore_ascii_case(group))
                })
                .map(|r| json!({"name": r["name"], "role": r["role"], "artistUri": r["artistUri"]}))
                .collect()
        };
        Ok(json!({"accountId": account, "spotifyTrackCredits": {
            "provider": "spotify", "operation": "queryNpvArtist",
            "queryHash": "e1ae46a21911a3075c1aa29bf09a6c60f9a45b6a2b1132429f10ad06c299b5d7",
            "binding": {"trackId": track_id, "trackUri": track_uri, "trackTitle": title, "expectedDurationMilliseconds": duration,
                        "artistIds": artist_ids, "mainArtistUri": artist_uri,
                        "bindsThrough": "exact queryNpvArtist trackUri variable", "providerEchoedTrackIdentity": false},
            "credits": {"paginationStatus": status, "paginationTerminal": terminal, "pagesFetched": pages, "rowCount": rows.len(),
                        "totalCount": total, "rows": rows, "rowsWellFormed": true, "roleEvidenceComplete": false,
                        "performerCreditsComplete": false, "performerPreview": pick("performers"),
                        "genericArtistCreditPreview": pick("artist"), "classificationReady": false},
        }}))
    }

    /// Search by kind: track, artist, album, playlist or profile.
    pub async fn search(
        &self,
        query: &str,
        kind: Option<&str>,
        limit: Option<f64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(unsupported("Search query is empty."));
        }
        let kind = kind
            .filter(|k| ["track", "artist", "album", "playlist", "profile"].contains(k))
            .unwrap_or("track");
        let limit = limit
            .filter(|l| l.is_finite() && *l >= 1.0)
            .map_or(20, |l| (l.floor() as u64).min(50));
        let offset: u64 = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let (account, token) = self.account_and_token().await?;
        let body = if kind == "profile" {
            self.verifier.graphql(self.http, &token, "searchUsers", json!({"searchTerm": query, "offset": offset, "limit": limit, "includeAudiobooks": true, "includePreReleases": false, "includeAlbumPreReleases": false, "includeAuthors": false, "includeEpisodeContentRatingsV2": false}), self.now_ms).await?
        } else {
            self.verifier.graphql(self.http, &token, "searchDesktop", json!({"searchTerm": query, "offset": offset, "limit": limit, "numberOfTopResults": 5, "includeAudiobooks": false, "includeArtistHasConcertsField": false, "includePreReleases": false, "includeLocalConcertsField": false, "includeAuthors": false}), self.now_ms).await?
        };
        let section = body
            .pointer("/data/searchV2")
            .ok_or_else(|| changed("Spotify search response was not recognized."))?;
        let key = match kind {
            "track" => "tracksV2",
            "artist" => "artists",
            "album" => "albumsV2",
            "playlist" => "playlists",
            _ => "profiles",
        };
        let result = if kind == "profile" {
            section.get("users")
        } else {
            section.get(key)
        };
        let result = result
            .filter(|r| r.get("items").is_some_and(Value::is_array))
            .ok_or_else(|| changed("Spotify search result section was not recognized."))?;
        let raw = result["items"].as_array().cloned().unwrap_or_default();
        let mut items: Vec<Value> = Vec::new();
        for wrapper in &raw {
            let item = wrapper.get("item").unwrap_or(wrapper);
            let data = item.get("data").unwrap_or(item);
            let row = match kind {
                "track" => {
                    let uri = first(&[item.get("_uri"), item.get("uri")]).and_then(Value::as_str);
                    spotify_track(data, None, uri)?.map(|t| json!({"id": t["trackId"], "kind": kind, "title": t["title"], "subtitle": t["artist"], "url": t["url"], "artworkUrl": t["artworkUrl"], "data": merge(&t, json!({"id": t["trackId"], "provider": "spotify"}))}))
                }
                "artist" => spotify_artist(data),
                "album" => spotify_album(data),
                "playlist" => spotify_playlist(data, None, "").map(|p| json!({"id": p["id"], "kind": kind, "title": p["title"], "subtitle": p["ownerName"].as_str().unwrap_or(""), "url": p["url"], "artworkUrl": p["artworkUrl"], "data": p})),
                _ => {
                    let profile = data.get("profile").unwrap_or(data);
                    let trimmed = |vals: &[Option<&Value>]| vals.iter().flatten().filter_map(|v| v.as_str().map(str::trim)).find(|v| !v.is_empty()).map(str::to_owned);
                    let seg = |v: Option<&Value>| last_segment(v);
                    let mut id = trimmed(&[data.get("id")]).or_else(|| seg(data.get("uri"))).or_else(|| seg(data.get("_uri"))).or_else(|| trimmed(&[item.get("id")])).or_else(|| seg(item.get("uri"))).or_else(|| seg(item.get("_uri"))).or_else(|| trimmed(&[profile.get("id")])).or_else(|| seg(profile.get("uri"))).or_else(|| seg(profile.get("_uri"))).or_else(|| trimmed(&[profile.get("username"), data.get("username")]));
                    if let Some(i) = id.as_mut() {
                        if let Some(rest) = i.strip_prefix("spotify:user:") { *i = rest.to_owned(); }
                    }
                    id.map(|id| {
                        let title = trimmed(&[profile.get("displayName"), profile.get("name"), data.get("displayName"), data.get("name"), data.get("username")]).unwrap_or_else(|| id.clone());
                        json!({"id": id, "kind": "profile", "title": title, "subtitle": "Profile",
                               "url": format!("https://open.spotify.com/user/{}", urlencode(&id)),
                               "artworkUrl": images(profile.get("avatar").or_else(|| data.get("avatar"))),
                               "data": {"provider": "spotify", "accountId": id, "displayName": title}})
                    })
                }
            };
            if let Some(row) = row {
                items.push(row);
            }
        }
        let raw_total = result
            .get("totalCount")
            .filter(|v| !v.is_null() && v.as_str() != Some(""));
        let total = raw_total.and_then(|v| number(Some(v))).map(|n| n as u64);
        let more = match total {
            None => raw.len() as u64 >= limit,
            Some(t) => offset + (raw.len() as u64) < t,
        };
        if kind == "profile" {
            if let Some(paging) = result
                .get("pagingInfo")
                .filter(|p| p.get("nextOffset").is_some())
            {
                let next = &paging["nextOffset"];
                if !next.is_null() && !next.as_u64().is_some_and(|n| n > offset) {
                    return Err(changed(
                        "Spotify profile search returned an invalid continuation.",
                    ));
                }
                return Ok(
                    json!({"accountId": account, "items": items, "nextCursor": next.as_u64().map(|n| n.to_string()),
                    "rawCount": raw.len(), "unrecognizedCount": raw.len() - items.len()}),
                );
            }
        }
        let mut out = json!({"accountId": account, "items": items,
            "nextCursor": (!raw.is_empty() && more).then(|| (offset + raw.len() as u64).to_string()),
            "rawCount": raw.len(), "unrecognizedCount": raw.len().saturating_sub(items.len())});
        if kind == "album" {
            out["total"] = catalog_count(result.get("totalCount"))
                .map(|t| json!(t))
                .unwrap_or(Value::Null);
        }
        Ok(out)
    }
}

fn merge(base: &Value, extra: Value) -> Value {
    let mut out = base.clone();
    if let (Some(target), Some(add)) = (out.as_object_mut(), extra.as_object()) {
        for (k, v) in add {
            target.insert(k.clone(), v.clone());
        }
    }
    out
}
