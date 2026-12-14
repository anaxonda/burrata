use super::{err, Result, Store};
use burrata_core::{artist_ref::ArtistRef, catalog_artist_proof::Proof};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Link,
    Unlink,
    Clear,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AutoArtistLinkRecord {
    pub artist: ArtistRef,
    pub evidence: Proof,
    pub verified_at: u64,
    #[serde(default)]
    pub settings_signature: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overrides {
    pub links: Vec<ArtistRef>,
    pub unlinks: Vec<ArtistRef>,
    #[serde(default)]
    pub auto_links: Vec<AutoArtistLinkRecord>,
}

pub fn read_auto_meta_tx(
    conn: &Connection,
    source: &ArtistRef,
    target_provider: &str,
) -> Result<Option<AutoArtistLinkRecord>> {
    let row: Option<String> = conn
        .query_row(
            "SELECT automatic_evidence FROM artist_manual_links
             WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3",
            params![source.provider, source.id, target_provider],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(err)?
        .flatten();
    row.map(|value| serde_json::from_str(&value).map_err(err))
        .transpose()
}

pub fn write_auto_meta_tx(
    conn: &Connection,
    source: &ArtistRef,
    record: &AutoArtistLinkRecord,
) -> Result<()> {
    let encoded = serde_json::to_string(record).map_err(err)?;
    conn.execute(
        "UPDATE artist_manual_links SET automatic_evidence=?5
         WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3 AND target_id=?4",
        params![
            source.provider,
            source.id,
            record.artist.provider,
            record.artist.id,
            encoded
        ],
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

pub fn validate_pair(source: &ArtistRef, target: &ArtistRef) -> Result<()> {
    let valid = |artist: &ArtistRef| {
        matches!(
            artist.provider.as_str(),
            "musicbrainz" | "youtube-music" | "spotify" | "bandcamp" | "discogs" | "monochrome"
        ) && !artist.id.is_empty()
            && artist.id.len() <= 512
            && if artist.provider == "bandcamp" {
                burrata_core::bandcamp_url::native_artist_origin(&artist.id)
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

pub fn is_unlinked(conn: &Connection, source: &ArtistRef, target: &ArtistRef) -> Result<bool> {
    let (first, second) = ordered_pair(source, target);
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM artist_manual_unlinks
         WHERE first_provider=?1 AND first_id=?2 AND second_provider=?3 AND second_id=?4)",
        params![first.provider, first.id, second.provider, second.id],
        |row| row.get(0),
    )
    .map_err(err)
}

pub fn directional_link(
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

pub fn insert_link(conn: &Connection, source: &ArtistRef, target: &ArtistRef) -> Result<usize> {
    conn.execute(
        "INSERT INTO artist_manual_links(source_provider,source_id,target_provider,target_id)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT(source_provider,source_id,target_provider) DO UPDATE SET target_id=excluded.target_id,automatic_evidence=NULL",
        params![source.provider, source.id, target.provider, target.id],
    ).map_err(err)
}

pub fn insert_unlink(conn: &Connection, source: &ArtistRef, target: &ArtistRef) -> Result<usize> {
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
    pub fn artist_overrides(&self, source: &ArtistRef) -> Result<Overrides> {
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

    /// Direct edges in either direction, with the original proof on each edge.
    /// The caller decides which proofs are valid for its particular inference.
    pub fn direct_artist_links(
        &self,
        artist: &ArtistRef,
        provider: &str,
    ) -> Result<Vec<(ArtistRef, Option<AutoArtistLinkRecord>)>> {
        let conn = self.lock_read_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT target_id,automatic_evidence,1 FROM artist_manual_links
             WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3
             UNION ALL
             SELECT source_id,automatic_evidence,0 FROM artist_manual_links
             WHERE target_provider=?1 AND target_id=?2 AND source_provider=?3 LIMIT 16",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map(params![artist.provider, artist.id, provider], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })
            .map_err(err)?;
        rows.map(|row| {
            let (id, raw, outgoing) = row.map_err(err)?;
            let peer = ArtistRef {
                provider: provider.to_owned(),
                id,
            };
            let record: Option<AutoArtistLinkRecord> = raw
                .map(|raw| serde_json::from_str(&raw))
                .transpose()
                .map_err(err)?;
            if record
                .as_ref()
                .is_some_and(|record| &record.artist != if outgoing { &peer } else { artist })
            {
                return Err("Artist link evidence names a different target".into());
            }
            Ok((peer, record))
        })
        .collect()
    }

    pub fn set_artist_override(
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
                    insert_link(&tx, source, target)?;
                }
                Decision::Clear => {
                    delete_link(&tx, source, target)?;
                }
                Decision::Unlink => unreachable!(),
            }
        }
        tx.commit().map_err(err)
    }

    pub fn target_linked_to_different_anchor(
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
                    UNION ALL
                    SELECT 1 FROM artist_manual_links
                    WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3 AND target_id!=?4
                )",
                params![target.provider, target.id, anchor.provider, anchor.id],
                |row| row.get(0),
            )
            .map_err(err)?;
        Ok(linked_elsewhere)
    }

    pub fn save_auto_artist_link(
        &self,
        source: &ArtistRef,
        target: &ArtistRef,
        evidence: &Proof,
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
                    UNION ALL
                    SELECT 1 FROM artist_manual_links
                    WHERE source_provider=?1 AND source_id=?2 AND target_provider=?3 AND target_id!=?4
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
            evidence: evidence.clone(),
            verified_at: chrono::Utc::now().timestamp().max(0) as u64,
            settings_signature: settings_signature.to_owned(),
        };
        write_auto_meta_tx(&tx, source, &record)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    pub fn remove_auto_artist_link(
        &self,
        source: &ArtistRef,
        expected: &AutoArtistLinkRecord,
    ) -> Result<bool> {
        validate_pair(source, &expected.artist)?;
        let _permit = self.try_library_write()?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        if read_auto_meta_tx(&tx, source, &expected.artist.provider)?.as_ref() != Some(expected) {
            return Ok(false);
        }
        delete_link(&tx, source, &expected.artist)?;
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
    fn fresh_library_starts_at_schema_17() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let _store = Store::open_for_test(&path).unwrap();
        assert_eq!(schema_version(&path), 17);
    }

    #[test]
    fn schema_16_upgrade_adds_automatic_evidence_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        drop(Store::open_for_test(&path).unwrap());
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "ALTER TABLE artist_manual_links DROP COLUMN automatic_evidence;
                 PRAGMA user_version=16;",
            )
            .unwrap();
        drop(legacy);

        let upgraded = Store::open_for_test(&path).unwrap();
        assert_eq!(schema_version(&path), 17);
        let evidence_columns: i64 = upgraded.lock_read_connection().unwrap()
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('artist_manual_links') WHERE name='automatic_evidence'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(evidence_columns, 1);
    }

    #[test]
    fn schema_15_upgrade_preserves_library_data_and_reopening_preserves_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        drop(Store::open_for_test(&path).unwrap());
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

        let upgraded = Store::open_for_test(&path).unwrap();
        assert_eq!(schema_version(&path), 17);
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
        let reopened = Store::open_for_test(&path).unwrap();
        assert_eq!(schema_version(&path), 17);
        assert_eq!(reopened.artist_overrides(&b).unwrap().unlinks, vec![a]);
    }

    #[test]
    fn auto_links_persist_respect_unlinks_and_remove_only_auto_on_contradiction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let store = Store::open_for_test(&path).unwrap();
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
            .save_auto_artist_link(
                &mb1,
                &ytm,
                &Proof::U {
                    reason: "unique_name".into()
                },
                "Balanced"
            )
            .unwrap());
        store
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM provider_cache", [])
            .unwrap();
        let before = store.artist_overrides(&mb1).unwrap().auto_links;
        drop(store);
        let legacy = Connection::open(&path).unwrap();
        legacy.execute_batch("PRAGMA user_version=15;").unwrap();
        drop(legacy);

        let store = Store::open_for_test(&path).unwrap();
        assert_eq!(schema_version(&path), 17);
        let overrides = store.artist_overrides(&mb1).unwrap();
        assert_eq!(overrides.auto_links, before);
        assert!(overrides.links.is_empty());
        assert_eq!(overrides.auto_links.len(), 1);
        assert_eq!(overrides.auto_links[0].evidence.kind_code(), "U");

        // Cross-anchor conflict: same target cannot auto-link to mb2.
        assert!(!store
            .save_auto_artist_link(
                &mb2,
                &ytm,
                &Proof::U {
                    reason: "unique_name".into()
                },
                "Balanced"
            )
            .unwrap());

        // Contradiction removes auto-link without inserting permanent manual unlink.
        assert!(store
            .remove_auto_artist_link(&mb1, &overrides.auto_links[0])
            .unwrap());
        let after = store.artist_overrides(&mb1).unwrap();
        assert!(after.auto_links.is_empty());
        assert!(after.unlinks.is_empty());

        // Permanent manual unlink blocks future auto-linking.
        store
            .set_artist_override(&mb1, &ytm, Decision::Unlink)
            .unwrap();
        assert!(!store
            .save_auto_artist_link(
                &mb1,
                &ytm,
                &Proof::U {
                    reason: "unique_name".into()
                },
                "Balanced"
            )
            .unwrap());

        // Manual link is never removed by contradiction auto-unlink.
        store
            .set_artist_override(&mb2, &ytm, Decision::Link)
            .unwrap();
        assert!(!store
            .remove_auto_artist_link(&mb2, &overrides.auto_links[0])
            .unwrap());
        assert_eq!(store.artist_overrides(&mb2).unwrap().links, vec![ytm]);
    }
}
