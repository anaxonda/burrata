//! A Spotify user's public playlists (`ownerId` listing). The profile service answers in
//! protobuf; the decoder is strict and bounded, and paging carries a consistency cursor so a
//! profile that changes while it is browsed is reported as truncated rather than silently skipped.
use crate::spotify_read::{changed, unsupported, urlencode, ReadError, SpotifyReader};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, Default, Clone)]
pub struct ProfilePlaylist {
    pub uri: String,
    pub name: String,
    pub image_url: String,
    pub owner_name: String,
    pub owner_uri: String,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn varint(&mut self) -> Option<u64> {
        let mut value: u64 = 0;
        for i in 0..10 {
            let byte = *self.data.get(self.at)?;
            self.at += 1;
            if i == 9 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 127) << (i * 7);
            if byte & 128 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn bytes(&mut self) -> Option<&[u8]> {
        let len = usize::try_from(self.varint()?).ok()?;
        if len > 2 * 1024 * 1024 || len > self.data.len() - self.at {
            return None;
        }
        let slice = &self.data[self.at..self.at + len];
        self.at += len;
        Some(slice)
    }

    fn skip(&mut self, wire: u64, field: u64, depth: u32) -> Option<()> {
        if !(1..=536_870_911).contains(&field) || depth > 16 {
            return None;
        }
        match wire {
            0 => self.varint().map(|_| ()),
            1 => (self.data.len() - self.at >= 8).then(|| self.at += 8),
            2 => self.bytes().map(|_| ()),
            5 => (self.data.len() - self.at >= 4).then(|| self.at += 4),
            3 => {
                while self.at < self.data.len() {
                    let tag = self.varint()?;
                    if tag == 0 {
                        return None;
                    }
                    let (child, child_wire) = (tag >> 3, tag & 7);
                    if !(1..=536_870_911).contains(&child) {
                        return None;
                    }
                    if child_wire == 4 {
                        return (child == field).then_some(());
                    }
                    self.skip(child_wire, child, depth + 1)?;
                }
                None
            }
            _ => None,
        }
    }
}

fn parse_playlist(raw: &[u8]) -> Option<ProfilePlaylist> {
    let mut r = Reader { data: raw, at: 0 };
    let mut p = ProfilePlaylist::default();
    while r.at < raw.len() {
        let tag = r.varint()?;
        if tag == 0 {
            return None;
        }
        let (field, wire) = (tag >> 3, tag & 7);
        match field {
            1 | 2 | 3 | 5 | 6 => {
                if wire != 2 {
                    return None;
                }
                let max = if field == 3 { 8192 } else { 4096 };
                let part = r.bytes()?;
                if part.len() > max {
                    return None;
                }
                let value = String::from_utf8(part.to_vec()).ok()?;
                match field {
                    1 => p.uri = value,
                    2 => p.name = value,
                    3 => p.image_url = value,
                    5 => p.owner_name = value,
                    _ => p.owner_uri = value,
                }
            }
            4 | 7 => {
                if wire != 0 || r.varint()? > 2_147_483_647 {
                    return None;
                }
            }
            _ => r.skip(wire, field, 0)?,
        }
    }
    Some(p)
}

/// `(playlists, total_public_playlists_count)` from a paged profile answer.
pub fn decode_page(bytes: &[u8]) -> Option<(Vec<ProfilePlaylist>, u64)> {
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mut r = Reader { data: bytes, at: 0 };
    let (mut playlists, mut total) = (Vec::new(), 0u64);
    while r.at < bytes.len() {
        let tag = r.varint()?;
        if tag == 0 {
            return None;
        }
        let (field, wire) = (tag >> 3, tag & 7);
        match field {
            1 => {
                if wire != 2 || playlists.len() >= 200 {
                    return None;
                }
                playlists.push(parse_playlist(r.bytes()?)?);
            }
            2 => {
                if wire != 0 {
                    return None;
                }
                total = r.varint().filter(|t| *t <= 2_147_483_647)?;
            }
            _ => r.skip(wire, field, 0)?,
        }
    }
    Some((playlists, total))
}

/// Whether an answer looks like the paged envelope (empty, or field 1 / field 2 at the top).
fn has_envelope(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let mut r = Reader { data: bytes, at: 0 };
    let mut seen = 0;
    while r.at < bytes.len() && seen < 10_000 {
        let Some(tag) = r.varint() else { return false };
        let (field, wire) = (tag >> 3, tag & 7);
        if tag == 0 || !(1..=536_870_911).contains(&field) || matches!(wire, 4 | 6 | 7) {
            return false;
        }
        if (field == 1 && wire == 2) || (field == 2 && wire == 0) {
            return true;
        }
        if r.skip(wire, field, 0).is_none() {
            return false;
        }
        seen += 1;
    }
    false
}

fn sha(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn playlist_id(p: &ProfilePlaylist) -> Option<String> {
    let parts: Vec<&str> = p.uri.split(':').collect();
    let id = match parts.as_slice() {
        ["spotify", "playlist", id] => Some(*id),
        ["spotify", "user", user, "playlist", id]
            if !user.is_empty()
                && !user
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || "/\\?#".contains(c)) =>
        {
            Some(*id)
        }
        _ => None,
    }?;
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
}

fn safe_artwork(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split('/').next().unwrap_or("");
    (!host.is_empty() && !host.contains('@')).then(|| url.to_owned())
}

fn owner_from(p: &ProfilePlaylist) -> Option<String> {
    let valid = |u: &str| {
        !u.is_empty()
            && !u.contains(':')
            && !u
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "/\\?#".contains(c))
    };
    p.owner_uri
        .strip_prefix("spotify:user:")
        .filter(|u| valid(u))
        .map(str::to_owned)
        .or_else(|| {
            let parts: Vec<&str> = p.uri.split(':').collect();
            match parts.as_slice() {
                ["spotify", "user", user, "playlist", id] if valid(user) && id.len() == 22 => {
                    Some((*user).to_owned())
                }
                _ => None,
            }
        })
}

fn owner_arg(raw: &str) -> Result<String, ReadError> {
    let mut owner = raw.to_owned();
    if raw.to_lowercase().starts_with("http://") || raw.to_lowercase().starts_with("https://") {
        let rest = raw
            .strip_prefix("https://")
            .ok_or_else(|| unsupported("Only Spotify profile URLs are supported."))?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        if host != "open.spotify.com" {
            return Err(unsupported("Only Spotify profile URLs are supported."));
        }
        let path = path
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let path = path.strip_suffix("/playlists").unwrap_or(path);
        let user = path
            .strip_prefix("user/")
            .filter(|u| !u.is_empty())
            .ok_or_else(|| unsupported("Spotify owner URL must identify a user profile."))?;
        owner = crate::youtube_verify::percent_decode(user)
            .ok_or_else(|| unsupported("Spotify profile URL encoding is invalid."))?;
    }
    if let Some(rest) = owner.strip_prefix("spotify:user:") {
        owner = rest.to_owned();
    }
    if owner.is_empty()
        || owner.len() > 180
        || owner
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/\\?#".contains(c))
    {
        return Err(unsupported("Spotify user ID is invalid."));
    }
    Ok(owner)
}

impl SpotifyReader<'_> {
    async fn profile_page(
        &self,
        token: &str,
        owner: &str,
        offset: u64,
        limit: u64,
        allow_unknown_empty: bool,
        last_total: Option<u64>,
        expected: Option<u64>,
    ) -> Result<(Vec<ProfilePlaylist>, u64, bool), ReadError> {
        let url = format!("https://spclient.wg.spotify.com/user-profile-view/v3/profile/{}/playlists?offset={offset}&limit={limit}", urlencode(owner));
        let response = self
            .http
            .send(crate::http::HttpRequest {
                method: "GET",
                url,
                headers: vec![
                    ("Authorization".into(), format!("Bearer {token}")),
                    ("Accept".into(), "application/x-protobuf".into()),
                ],
                body: None,
                timeout: std::time::Duration::from_secs(15),
            })
            .await
            .map_err(|e| ReadError {
                code: "PROVIDER_CHANGED",
                message: e,
            })?;
        match response.status {
            401 | 403 => {
                return Err(ReadError {
                    code: "SIGN_IN_REQUIRED",
                    message: "Sign in to Spotify, then retry.".into(),
                })
            }
            429 => {
                return Err(ReadError {
                    code: "RATE_LIMITED",
                    message: "Spotify is rate limiting profile requests. Try again shortly.".into(),
                })
            }
            s if !(200..300).contains(&s) => {
                return Err(changed(&format!(
                    "Spotify profile playlist request failed ({s})."
                )))
            }
            _ => {}
        }
        if allow_unknown_empty && response.status == 200 && response.body.is_empty() {
            return Ok((Vec::new(), last_total.or(expected).unwrap_or(0), true));
        }
        if !has_envelope(&response.body) {
            return Err(changed(
                "Spotify profile playlist response was not a recognized binary page.",
            ));
        }
        let (rows, total) = decode_page(&response.body)
            .ok_or_else(|| changed("Spotify profile playlist response was not recognized."))?;
        Ok((rows, total, false))
    }

    /// One page of a user's public playlists. `cursor` is the opaque value a previous page returned.
    pub async fn list_owner_playlists(
        &self,
        owner: &str,
        limit: Option<f64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let limit = limit
            .filter(|l| l.is_finite())
            .map_or(25, |l| (l.max(1.0).floor() as u64).min(50));
        let max_offset = 10_000_000u64;
        let lifetime_ms = 24 * 60 * 60 * 1000u64;
        let owner = owner_arg(owner)?;
        let (account, token) = self.account_and_token().await?;
        let (owner_hash, account_hash) = (sha(&owner), sha(&account));
        let cursor = cursor.filter(|c| !c.is_empty() && *c != "0");
        let (mut offset, mut expected_max, mut last_total, mut prev) = (
            0u64,
            None::<u64>,
            None::<u64>,
            None::<(u64, u64, u64, String)>,
        );
        let mut inconsistent = false;
        let reset = |m: &str| ReadError {
            code: "CURSOR_RESET_REQUIRED",
            message: m.to_owned(),
        };
        if let Some(token_text) = cursor {
            if [
                "sp-profile-v1:",
                "sp-profile-v2:",
                "sp-profile-v3:",
                "sp-profile-v4:",
            ]
            .iter()
            .any(|p| token_text.starts_with(p))
            {
                return Err(reset("This Spotify profile cursor is from an older paging version. Refresh the profile to continue."));
            }
            let body = token_text
                .strip_prefix("sp-profile-v5:")
                .ok_or_else(|| unsupported("Spotify public profile playlist cursor is invalid."))?;
            let f: Vec<&str> = body.split(':').collect();
            if f.len() != 11 {
                return Err(unsupported(
                    "Spotify public profile playlist cursor is invalid.",
                ));
            }
            let n = |i: usize| f[i].parse::<u64>().ok();
            let hex64 = |i: usize| {
                f[i].len() == 64 && f[i].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            };
            if !(hex64(2) && hex64(3) && hex64(8))
                || n(0).is_none()
                || n(1).is_none()
                || n(4).is_none()
                || n(5).is_none()
                || n(6).is_none()
                || n(7).is_none()
                || n(9).is_none()
                || !matches!(f[10], "0" | "1")
            {
                return Err(unsupported(
                    "Spotify public profile playlist cursor is invalid.",
                ));
            }
            let (o, em, expires, ps, pc, pl, lt) = (
                n(0).unwrap_or(0),
                n(1).unwrap_or(0),
                n(4).unwrap_or(0),
                n(5).unwrap_or(0),
                n(6).unwrap_or(0),
                n(7).unwrap_or(0),
                n(9).unwrap_or(0),
            );
            if o < 1
                || o > max_offset
                || em > 2_147_483_647
                || expires <= self.now_ms
                || expires > self.now_ms + lifetime_ms
                || pc < 1
                || pc > 50
                || pl < pc
                || pl > 50
                || ps + pl != o
                || lt > 2_147_483_647
            {
                return Err(reset("This Spotify profile cursor is invalid or expired. Refresh the profile to continue."));
            }
            if f[2] != owner_hash {
                return Err(reset("This Spotify profile cursor belongs to a different owner. Refresh the profile to continue."));
            }
            if f[3] != account_hash {
                return Err(reset("This Spotify profile cursor belongs to a different account. Refresh the profile to continue."));
            }
            offset = o;
            expected_max = Some(em);
            last_total = Some(lt);
            inconsistent = f[10] == "1";
            prev = Some((ps, pc, pl, f[8].to_owned()));
        }
        let mut previous_ids: Vec<String> = Vec::new();
        if let Some((start, count, plimit, hash)) = &prev {
            let (rows, total, _) = self
                .profile_page(
                    &token,
                    &owner,
                    *start,
                    *plimit,
                    false,
                    last_total,
                    expected_max,
                )
                .await?;
            previous_ids = rows.iter().filter_map(playlist_id).collect();
            if previous_ids.len() as u64 != *count
                || previous_ids.len() != rows.len()
                || sha(&previous_ids.join(",")) != *hash
            {
                return Err(changed(
                    "Spotify profile playlist boundary changed during browsing.",
                ));
            }
            let em = expected_max.unwrap_or(0).max(total);
            expected_max = Some(em);
            if Some(total) != last_total
                || total != em
                || rows.len() as u64 != (*plimit).min(em.saturating_sub(*start))
            {
                inconsistent = true;
            }
        }
        let (rows, reported_total, unverified_empty) = self
            .profile_page(
                &token,
                &owner,
                offset,
                limit,
                cursor.is_some() && offset > 0,
                last_total,
                expected_max,
            )
            .await?;
        let em = expected_max.unwrap_or(0).max(reported_total);
        expected_max = Some(em);
        if unverified_empty
            || last_total.is_some_and(|lt| reported_total != lt || reported_total != em)
        {
            inconsistent = true;
        }
        if rows.len() as u64 != limit.min(em.saturating_sub(offset)) {
            inconsistent = true;
        }
        let ids: Vec<String> = rows
            .iter()
            .map(|r| {
                playlist_id(r).ok_or_else(|| {
                    changed(
                        "Spotify profile playlist entries were not recognized or were duplicated.",
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        if ids
            .iter()
            .enumerate()
            .any(|(i, id)| ids.iter().position(|x| x == id) != Some(i))
        {
            return Err(changed(
                "Spotify profile playlist entries were not recognized or were duplicated.",
            ));
        }
        if ids.iter().any(|id| previous_ids.contains(id)) {
            inconsistent = true;
        }
        let items: Vec<Value> = rows.iter().zip(&ids).map(|(r, id)| {
            let owner_id = owner_from(r);
            json!({"id": id, "provider": "spotify",
                "title": if r.name.is_empty() { "Untitled playlist".to_owned() } else { r.name.clone() },
                "url": format!("https://open.spotify.com/playlist/{id}"), "ownerId": owner_id,
                "ownerUrl": owner_id.as_ref().map(|o| format!("https://open.spotify.com/user/{}", urlencode(o))),
                "ownerName": (!r.owner_name.is_empty()).then(|| r.owner_name.clone()),
                "artworkUrl": safe_artwork(&r.image_url), "total": null, "visibility": "public", "isPublic": true, "canEdit": false})
        }).collect();
        let next_offset = offset + limit;
        let progress = !items.is_empty();
        let can_continue = next_offset < max_offset && (next_offset < em || inconsistent);
        let next = (progress && can_continue).then(|| format!("sp-profile-v5:{next_offset}:{em}:{owner_hash}:{account_hash}:{}:{offset}:{}:{limit}:{}:{reported_total}:{}",
            self.now_ms + lifetime_ms, ids.len(), sha(&ids.join(",")), if inconsistent { 1 } else { 0 }));
        let at_limit = next_offset >= max_offset && next_offset < em;
        let truncated = inconsistent || at_limit || (next.is_none() && next_offset < em);
        let complete = next.is_none() && !truncated && offset + items.len() as u64 >= em;
        let total = if em == 0 && (!items.is_empty() || inconsistent) {
            Value::Null
        } else {
            json!(em)
        };
        Ok(
            json!({"accountId": account, "items": items, "nextCursor": next, "totalCount": total,
                  "truncated": truncated, "complete": complete, "snapshotConsistency": "progressive"}),
        )
    }
}
