//! Where a library file really lives when that is not a plain path on this device.
//!
//! `local_assets.path` stays the path every reader uses (exported files are readable by path for the app
//! that created them). A locator row adds the storage kind (`mediastore`, later `saf`) and the opaque
//! locator for that kind (a content URI), plus a readable label. Rows are local to this device: they are
//! never synced, and a record that arrives from another device has no row, so it is never treated as a
//! local file. The table is additive schema created on open.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetLocator {
    pub asset_id: String,
    pub kind: String,
    pub locator: String,
    pub label: String,
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS asset_locators(
            asset_id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            locator TEXT NOT NULL,
            label TEXT NOT NULL DEFAULT ''
         );",
    )
    .map_err(err)
}

/// The asset's library path moved to another file: the granted-folder document it used to name is no longer
/// its file. (A `mediastore` row is always addressed through the library path, so it stays valid.)
pub(super) fn forget_document(conn: &Connection, asset_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM asset_locators WHERE asset_id=?1 AND kind='saf'",
        [asset_id],
    )
    .map_err(err)?;
    Ok(())
}

impl Store {
    pub fn set_asset_locator(&self, locator: &AssetLocator) -> Result<()> {
        let conn = self.lock_connection()?;
        conn.execute(
            "INSERT INTO asset_locators(asset_id,kind,locator,label) VALUES(?1,?2,?3,?4)
             ON CONFLICT(asset_id) DO UPDATE SET kind=?2,locator=?3,label=?4",
            params![
                locator.asset_id,
                locator.kind,
                locator.locator,
                locator.label
            ],
        )
        .map_err(err)?;
        Ok(())
    }

    pub fn get_asset_locator(&self, asset_id: &str) -> Result<Option<AssetLocator>> {
        let conn = self.lock_connection()?;
        conn.query_row(
            "SELECT asset_id,kind,locator,label FROM asset_locators WHERE asset_id=?1",
            [asset_id],
            |r| {
                Ok(AssetLocator {
                    asset_id: r.get(0)?,
                    kind: r.get(1)?,
                    locator: r.get(2)?,
                    label: r.get(3)?,
                })
            },
        )
        .optional()
        .map_err(err)
    }

    /// Library paths of every asset recorded with this locator kind (for availability checks outside the lock).
    pub fn asset_paths_with_locator_kind(&self, kind: &str) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare("SELECT a.path FROM local_assets a JOIN asset_locators l ON l.asset_id=a.id WHERE l.kind=?1")
            .map_err(err)?;
        let rows = stmt
            .query_map([kind], |r| r.get::<_, String>(0))
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)
    }

    pub fn delete_asset_locator(&self, asset_id: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        conn.execute("DELETE FROM asset_locators WHERE asset_id=?1", [asset_id])
            .map_err(err)?;
        Ok(())
    }

    /// The asset recorded for this locator and its current library path, if any.
    pub fn find_asset_by_locator(
        &self,
        kind: &str,
        locator: &str,
    ) -> Result<Option<(String, String)>> {
        let conn = self.lock_connection()?;
        conn.query_row(
            "SELECT a.id,a.path FROM asset_locators l JOIN local_assets a ON a.id=l.asset_id WHERE l.kind=?1 AND l.locator=?2",
            params![kind, locator],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(err)
    }

    /// Give an asset whose file a restore could not find (`burrata-missing://`) back its granted-folder
    /// document. The caller has just read the document and passes the hash of its bytes. Returns false, and
    /// changes nothing, when the asset is not missing, holds other audio, or the document or path is taken.
    pub fn reconnect_missing_asset(
        &self,
        document_hash: &str,
        path: &str,
        locator: &AssetLocator,
    ) -> Result<bool> {
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT payload FROM local_assets WHERE id=?1 AND hash=?2 AND substr(path,1,length(?3))=?3
                 AND NOT EXISTS(SELECT 1 FROM local_assets WHERE path=?4)
                 AND NOT EXISTS(SELECT 1 FROM asset_locators l JOIN local_assets a ON a.id=l.asset_id
                                WHERE l.kind=?5 AND l.locator=?6 AND l.asset_id<>?1)",
                params![
                    locator.asset_id,
                    document_hash,
                    burrata_core::local_source::MISSING_SCHEME,
                    path,
                    locator.kind,
                    locator.locator
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(raw) = raw else {
            return Ok(false);
        };
        let mut asset: LocalAsset = decode(raw)?;
        Self::relink_file_record(&mut asset, path);
        asset.track.asset_id = Some(asset.id.clone());
        asset.track.local_availability = "available".into();
        tx.execute(
            "UPDATE local_assets SET path=?1,payload=?2 WHERE id=?3",
            params![path, encode(&asset)?, asset.id],
        )
        .map_err(err)?;
        tx.execute(
            "INSERT INTO asset_locators(asset_id,kind,locator,label) VALUES(?1,?2,?3,?4)
             ON CONFLICT(asset_id) DO UPDATE SET kind=?2,locator=?3,label=?4",
            params![
                locator.asset_id,
                locator.kind,
                locator.locator,
                locator.label
            ],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    /// The asset already recorded for this locator (an imported SAF document), if any.
    pub fn find_asset_id_by_locator(&self, kind: &str, locator: &str) -> Result<Option<String>> {
        let conn = self.lock_connection()?;
        conn.query_row(
            "SELECT l.asset_id FROM asset_locators l JOIN local_assets a ON a.id=l.asset_id WHERE l.kind=?1 AND l.locator=?2",
            params![kind, locator],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)
    }
}
