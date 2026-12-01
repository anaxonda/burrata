use super::{decode, encode, err, Result, Store};
use crate::artists::ArtistRef;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const AUTO_LINK_META_NAMESPACE: &str = "artists.auto-link.metadata.v1";
const AUTO_LINK_META_TTL_DAYS: i64 = 90;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Decision {
    Link,
    Unlink,
    Clear,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutoArtistLinkRecord {
    pub artist: ArtistRef,
    pub evidence_kind: String,
    #[serde(default)]
    pub matched_titles: Vec<String>,
    pub verified_at: u64,
    #[serde(default)]
    pub settings_signature: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overrides {
    pub links: Vec<ArtistRef>,
    pub unlinks: Vec<ArtistRef>,
    #[serde(default)]
    pub auto_links: Vec<AutoArtistLinkRecord>,
}

fn auto_meta_key(source: &ArtistRef, target_provider: &str) -> String {
    format!("v1:{}:{}:{}", source.provider, source.id, target_provider)
}

fn read_auto_meta_tx(
    conn: &Connection,
    source: &ArtistRef,
    target_provider: &str,
) -> Result<Option<AutoArtistLinkRecord>> {
    let key = auto_meta_key(source, target_provider);
    let row: Option<Vec<u8>> = conn
        .query_row(
            "SELECT payload FROM provider_cache WHERE namespace=?1 AND key=?2",
            params![AUTO_LINK_META_NAMESPACE, key],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    Ok(row.and_then(|bytes| {
        decode::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|value| serde_json::from_value::<AutoArtistLinkRecord>(value).ok())
    }))
}

fn write_auto_meta_tx(
    conn: &Connection,
    source: &ArtistRef,
    record: &AutoArtistLinkRecord,
) -> Result<()> {
    let key = auto_meta_key(source, &record.artist.provider);
    let value = serde_json::to_value(record).map_err(|error| error.to_string())?;
    let encoded = encode(&value)?;
    let expires_at =
        (chrono::Utc::now() + chrono::Duration::days(AUTO_LINK_META_TTL_DAYS)).to_rfc3339();
    conn.execute(
        "INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,?3,?4)
         ON CONFLICT(namespace,key) DO UPDATE SET payload=excluded.payload,expires_at=excluded.expires_at",
        params![AUTO_LINK_META_NAMESPACE, key, encoded, expires_at],
    )
    .map_err(err)?;
    Ok(())
}

fn delete_auto_meta_tx(conn: &Connection, source: &ArtistRef, target_provider: &str) -> Result<()> {
    let key = auto_meta_key(source, target_provider);
    conn.execute(
        "DELETE FROM provider_cache WHERE namespace=?1 AND key=?2",
        params![AUTO_LINK_META_NAMESPACE, key],
    )
    .map_err(err)?;
    Ok(())
}

fn ordered_pair<'a>(
    source: &'a ArtistRef,
    target: &'a ArtistRef,
) -> (&'a ArtistRef, &'a ArtistRef) {
    if source.provider < target.provider {
        (source, target)
    } else {
        (target, source)
    }
}

pub(crate) fn validate_pair(source: &ArtistRef, target: &ArtistRef) -> Result<()> {
    let valid = |artist: &ArtistRef| {
        matches!(
            artist.provider.as_str(),
            "musicbrainz" | "youtube-music" | "spotify" | "bandcamp" | "discogs" | "monochrome"
        ) && !artist.id.is_empty()
            && artist.id.len() <= 512
            && if artist.provider == "bandcamp" {
                crate::bandcamp_artist_http::native_artist_origin(&artist.id)
                    .is_some_and(|url| url.origin().ascii_serialization() == artist.id)
            } else {
                artist
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            }
    };
    if source.provider == target.provider || !valid(source) || !valid(target) {
        return Err("Invalid artist link identities".into());
    }
    Ok(())
}

pub(crate) fn is_unlinked(
    conn: &Connection,
    source: &ArtistRef,
    target: &ArtistRef,
) -> Result<bool> {
    let (first, second) = ordered_pair(source, target);
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM artist_manual_unlinks
         WHERE first_provider=?1 AND first_id=?2 AND second_provider=?3 AND second_id=?4)",
        params![first.provider, first.id, second.provider, second.id],
        |row| row.get(0),
    )
    .map_err(err)
}

pub(crate) fn directional_link(
    conn: &Connection,
    source: &ArtistRef,
    provider: &str,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT target_id FROM artist_manual_links
         WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3",
        params![source.provider, source.id, provider],
        |row| row.get(0),
    )
    .optional()
    .map_err(err)
}

pub(crate) fn insert_link(
    conn: &Connection,
    source: &ArtistRef,
    target: &ArtistRef,
) -> Result<usize> {
    conn.execute(
        "INSERT INTO artist_manual_links(source_provider,source_id,target_provider,target_id)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT(source_provider,source_id,target_provider) DO UPDATE SET target_id=excluded.target_id",
        params![source.provider, source.id, target.provider, target.id],
    ).map_err(err)
}

pub(crate) fn insert_unlink(
    conn: &Connection,
    source: &ArtistRef,
    target: &ArtistRef,
) -> Result<usize> {
    let (first, second) = ordered_pair(source, target);
    conn.execute(
        "INSERT INTO artist_manual_unlinks(first_provider,first_id,second_provider,second_id)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT DO NOTHING",
        params![first.provider, first.id, second.provider, second.id],
    )
    .map_err(err)
}

fn delete_link(conn: &Connection, source: &ArtistRef, target: &ArtistRef) -> Result<()> {
    conn.execute(
        "DELETE FROM artist_manual_links WHERE source_provider=?1 AND source_id=?2
         AND target_provider=?3 AND target_id=?4",
        params![source.provider, source.id, target.provider, target.id],
    )
    .map_err(err)?;
    Ok(())
}

impl Store {
    pub(crate) fn artist_overrides(&self, source: &ArtistRef) -> Result<Overrides> {
        let conn = self.lock_read_connection()?;
        let read = |sql| -> Result<Vec<ArtistRef>> {
            let mut stmt = conn.prepare(sql).map_err(err)?;
            let rows = stmt
                .query_map(params![source.provider, source.id], |row| {
                    Ok(ArtistRef {
                        provider: row.get(0)?,
                        id: row.get(1)?,
                    })
                })
                .map_err(err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(err)
        };
        let all_links = read(
            "SELECT target_provider,target_id FROM artist_manual_links
             WHERE source_provider=?1 AND source_id=?2 ORDER BY target_provider",
        )?;
        let mut manual_links = Vec::new();
        let mut auto_links = Vec::new();
        for target in all_links {
            if let Some(meta) = read_auto_meta_tx(&conn, source, &target.provider)?
                .filter(|record| record.artist == target)
            {
                auto_links.push(meta);
            } else {
                manual_links.push(target);
            }
        }
        Ok(Overrides {
            links: manual_links,
            unlinks: read(
                "SELECT second_provider,second_id FROM artist_manual_unlinks WHERE first_provider=?1 AND first_id=?2
                 UNION ALL
                 SELECT first_provider,first_id FROM artist_manual_unlinks WHERE second_provider=?1 AND second_id=?2",
            )?,
            auto_links,
        })
    }

    pub(crate) fn set_artist_override(
        &self,
        source: &ArtistRef,
        target: &ArtistRef,
        decision: Decision,
    ) -> Result<()> {
        validate_pair(source, target)?;
        let _permit = self.try_library_write()?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        if matches!(decision, Decision::Unlink) {
            delete_link(&tx, source, target)?;
            delete_link(&tx, target, source)?;
            delete_auto_meta_tx(&tx, source, &target.provider)?;
            delete_auto_meta_tx(&tx, target, &source.provider)?;
            insert_unlink(&tx, source, target)?;
        } else {
            let (first, second) = ordered_pair(source, target);
            tx.execute(
                "DELETE FROM artist_manual_unlinks WHERE first_provider=?1 AND first_id=?2
                 AND second_provider=?3 AND second_id=?4",
                params![first.provider, first.id, second.provider, second.id],
            )
            .map_err(err)?;
            match decision {
                Decision::Link => {
                    delete_auto_meta_tx(&tx, source, &target.provider)?;
                    insert_link(&tx, source, target)?;
                }
                Decision::Clear => {
                    delete_auto_meta_tx(&tx, source, &target.provider)?;
                    delete_link(&tx, source, target)?;
                }
                Decision::Unlink => unreachable!(),
            }
        }
        tx.commit().map_err(err)
    }

    pub(crate) fn auto_artist_link_meta(
        &self,
        source: &ArtistRef,
        target_provider: &str,
    ) -> Result<Option<AutoArtistLinkRecord>> {
        let conn = self.lock_read_connection()?;
        read_auto_meta_tx(&conn, source, target_provider)
    }

    pub(crate) fn target_linked_to_different_anchor(
        &self,
        anchor: &ArtistRef,
        target: &ArtistRef,
    ) -> Result<bool> {
        let conn = self.lock_read_connection()?;
        let linked_elsewhere: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM artist_manual_links
                    WHERE target_provider=?1 AND target_id=?2 AND source_provider=?3 AND source_id!=?4
                )",
                params![target.provider, target.id, anchor.provider, anchor.id],
                |row| row.get(0),
            )
            .map_err(err)?;
        if linked_elsewhere {
            return Ok(true);
        }
        let forward_elsewhere: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM artist_manual_links
                    WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3 AND target_id!=?4
                )",
                params![target.provider, target.id, anchor.provider, anchor.id],
                |row| row.get(0),
            )
            .map_err(err)?;
        Ok(forward_elsewhere)
    }

    pub(crate) fn save_auto_artist_link(
        &self,
        source: &ArtistRef,
        target: &ArtistRef,
        evidence_kind: &str,
        matched_titles: &[String],
        settings_signature: &str,
    ) -> Result<bool> {
        validate_pair(source, target)?;
        let _permit = self.try_library_write()?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        if is_unlinked(&tx, source, target)? {
            return Ok(false);
        }
        if let Some(existing_id) = directional_link(&tx, source, &target.provider)? {
            let meta = read_auto_meta_tx(&tx, source, &target.provider)?;
            let is_auto = meta
                .as_ref()
                .is_some_and(|record| record.artist.id == existing_id);
            if !is_auto {
                return Ok(false);
            }
        }
        let target_used_elsewhere: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM artist_manual_links
                    WHERE target_provider=?1 AND target_id=?2 AND source_provider=?3 AND source_id!=?4
                )",
                params![target.provider, target.id, source.provider, source.id],
                |row| row.get(0),
            )
            .map_err(err)?;
        if target_used_elsewhere {
            return Ok(false);
        }
        insert_link(&tx, source, target)?;
        let record = AutoArtistLinkRecord {
            artist: target.clone(),
            evidence_kind: evidence_kind.to_owned(),
            matched_titles: matched_titles.iter().take(5).cloned().collect(),
            verified_at: chrono::Utc::now().timestamp().max(0) as u64,
            settings_signature: settings_signature.to_owned(),
        };
        write_auto_meta_tx(&tx, source, &record)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    pub(crate) fn remove_auto_artist_link_on_contradiction(
        &self,
        source: &ArtistRef,
        target: &ArtistRef,
    ) -> Result<bool> {
        validate_pair(source, target)?;
        let _permit = self.try_library_write()?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let Some(meta) = read_auto_meta_tx(&tx, source, &target.provider)? else {
            return Ok(false);
        };
        if meta.artist != *target {
            return Ok(false);
        }
        delete_link(&tx, source, target)?;
        delete_auto_meta_tx(&tx, source, &target.provider)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_version(path: &std::path::Path) -> i64 {
        Connection::open(path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn fresh_library_starts_at_schema_16() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let _store = Store::open(&path).unwrap();
        assert_eq!(schema_version(&path), 16);
    }

    #[test]
    fn schema_15_upgrade_preserves_library_data_and_reopening_preserves_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        drop(Store::open(&path).unwrap());
        // The v16 migration only adds these two tables and their index.
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "BEGIN IMMEDIATE;
             DROP TABLE artist_manual_links;
             DROP TABLE artist_manual_unlinks;
             INSERT INTO collections(id,name) VALUES('legacy','Saved in schema 15');
             INSERT INTO settings(key,value) VALUES('schema-fixture','true');
             PRAGMA user_version=15;
             COMMIT;",
        )
        .unwrap();
        drop(old);
        assert_eq!(schema_version(&path), 15);

        let upgraded = Store::open(&path).unwrap();
        assert_eq!(schema_version(&path), 16);
        let conn = Connection::open(&path).unwrap();
        let collection: String = conn
            .query_row(
                "SELECT name FROM collections WHERE id='legacy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let setting: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key='schema-fixture'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(collection, "Saved in schema 15");
        assert_eq!(setting, "true");
        drop(conn);

        let a = ArtistRef {
            provider: "musicbrainz".into(),
            id: "a".into(),
        };
        let b = ArtistRef {
            provider: "youtube-music".into(),
            id: "b".into(),
        };
        upgraded
            .set_artist_override(&a, &b, Decision::Unlink)
            .unwrap();
        drop(upgraded);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(schema_version(&path), 16);
        assert_eq!(reopened.artist_overrides(&b).unwrap().unlinks, vec![a]);
    }

    #[test]
    fn auto_links_persist_respect_unlinks_and_remove_only_auto_on_contradiction() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();
        let mb1 = ArtistRef {
            provider: "musicbrainz".into(),
            id: "11111111-1111-4111-8111-111111111111".into(),
        };
        let mb2 = ArtistRef {
            provider: "musicbrainz".into(),
            id: "22222222-2222-4222-8222-222222222222".into(),
        };
        let ytm = ArtistRef {
            provider: "youtube-music".into(),
            id: "UCaaaaaaaaaaaaaaaaaaaaaa".into(),
        };
        assert!(store
            .save_auto_artist_link(&mb1, &ytm, "R1", &["sueno".into()], "Balanced")
            .unwrap());
        let overrides = store.artist_overrides(&mb1).unwrap();
        assert!(overrides.links.is_empty());
        assert_eq!(overrides.auto_links.len(), 1);
        assert_eq!(overrides.auto_links[0].evidence_kind, "R1");

        // Cross-anchor conflict: same target cannot auto-link to mb2.
        assert!(!store
            .save_auto_artist_link(&mb2, &ytm, "R1", &["sueno".into()], "Balanced")
            .unwrap());

        // Contradiction removes auto-link without inserting permanent manual unlink.
        assert!(store
            .remove_auto_artist_link_on_contradiction(&mb1, &ytm)
            .unwrap());
        let after = store.artist_overrides(&mb1).unwrap();
        assert!(after.auto_links.is_empty());
        assert!(after.unlinks.is_empty());

        // Permanent manual unlink blocks future auto-linking.
        store.set_artist_override(&mb1, &ytm, Decision::Unlink).unwrap();
        assert!(!store
            .save_auto_artist_link(&mb1, &ytm, "R1", &["sueno".into()], "Balanced")
            .unwrap());

        // Manual link is never removed by contradiction auto-unlink.
        store.set_artist_override(&mb2, &ytm, Decision::Link).unwrap();
        assert!(!store
            .remove_auto_artist_link_on_contradiction(&mb2, &ytm)
            .unwrap());
        assert_eq!(store.artist_overrides(&mb2).unwrap().links, vec![ytm]);
    }
}
