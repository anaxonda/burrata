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
