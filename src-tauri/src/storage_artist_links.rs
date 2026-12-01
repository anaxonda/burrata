use super::{err, Result, Store};
use crate::artists::ArtistRef;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Decision {
    Link,
    Unlink,
    Clear,
}

#[derive(Default, Serialize)]
pub(crate) struct Overrides {
    pub links: Vec<ArtistRef>,
    pub unlinks: Vec<ArtistRef>,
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
        Ok(Overrides {
            links: read(
                "SELECT target_provider,target_id FROM artist_manual_links
                 WHERE source_provider=?1 AND source_id=?2 ORDER BY target_provider",
            )?,
            unlinks: read(
                "SELECT second_provider,second_id FROM artist_manual_unlinks WHERE first_provider=?1 AND first_id=?2
                 UNION ALL
                 SELECT first_provider,first_id FROM artist_manual_unlinks WHERE second_provider=?1 AND second_id=?2",
            )?,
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
                Decision::Clear => delete_link(&tx, source, target)?,
                Decision::Unlink => unreachable!(),
            }
        }
        tx.commit().map_err(err)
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
}
