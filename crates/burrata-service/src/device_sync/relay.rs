use super::*;

impl DeviceSyncService {
    // Pages can outlive selection. A stale slot must stay invalid even if
    // consent was restored and a fresh copy now occupies the same key.
    pub(super) fn release_envelopes(
        &self,
        page: &mut Value,
        incoming_more: bool,
    ) -> Result<(), CommandError> {
        let Some(ops) = page["ops"].as_array_mut() else {
            return Ok(());
        };
        if !ops
            .iter()
            .any(|op| op["kind"] == KIND_SEALED && op["deleted"] == false)
        {
            return Ok(());
        }
        let me = self.device_id()?;
        let _guard = self.sharing_lock.lock().map_err(|_| fail(STOPPED))?;
        let mut trusted = None;
        let mut blocked = std::collections::BTreeSet::new();
        let mut keep = Vec::with_capacity(ops.len());
        for op in ops.drain(..) {
            if op["kind"] != KIND_SEALED {
                keep.push(op);
                continue;
            }
            let origin = op["origin"].as_str().unwrap_or_default();
            // Receipts cover a prefix of the sealed stream for each origin.
            // Retry its suffix from a fresh selection if a slot has changed.
            if blocked.contains(origin) {
                continue;
            }
            if op["deleted"] == false {
                let key = op["key"].as_str().unwrap_or_default();
                let hlc = op["hlc"].as_str().unwrap_or_default();
                // The permissions probe precedes the initiator's uploads.
                // Let it finish uploading withdrawals before forwarding.
                if (incoming_more && origin != me)
                    || !self
                        .store
                        .sync_sealed_current(key, origin, hlc)
                        .map_err(fail)?
                {
                    if origin != me {
                        blocked.insert(origin.to_owned());
                    }
                    continue;
                }
            }
            if op["deleted"] == false && origin == me {
                let key = op["key"].as_str().unwrap_or_default();
                let Some((_, to)) = key.rsplit_once('/') else {
                    continue;
                };
                let provider = op["payload"]["provider"].as_str().unwrap_or_default();
                if !self.connections_enabled() || !self.peer_connections_allowed(to)? {
                    continue;
                }
                if trusted.is_none() {
                    trusted = Some(self.trusted_devices()?);
                }
                let Some(member) = trusted.as_ref().and_then(|m| m.get(to)) else {
                    continue;
                };
                if !member.receives || !self.provider_allowed(to, member, provider)? {
                    continue;
                }
            }
            keep.push(op);
        }
        *ops = keep;
        if !blocked.is_empty() {
            page["more"] = json!(true);
        }
        Ok(())
    }
}
