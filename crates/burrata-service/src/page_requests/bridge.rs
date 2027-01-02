//! Requests to the page and their replies, one registry for the desktop app and the daemon.
//! The request is an event; the reply names the same id. A reply for an unknown or finished id is
//! ignored, every wait has an end, and a request nobody waits for any more is forgotten.
use super::*;

/// What is waiting for the page.
#[derive(Default)]
pub struct PageBridge {
    pub frontend_ready: AtomicBool,
    pub pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    pub identify_pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    pub identify_active: Mutex<Option<String>>,
    pub search_ui_pending: Mutex<HashMap<String, PendingSearchUi>>,
    pub search_ui_active: Mutex<Option<String>>,
    pub search_control_pending: Mutex<HashMap<String, PendingSearchControl>>,
    pub search_control_active: Mutex<Option<String>>,
    pub player_panel_pending: Mutex<HashMap<String, PendingPlayerPanel>>,
    pub player_panel_active: Mutex<Option<String>>,
    pub queue_ui_active: Mutex<Option<String>>,
    pub ui_navigation_pending: Mutex<HashMap<String, PendingUiNavigation>>,
    pub ui_navigation_active: Mutex<Option<String>>,
    pub release_download_operations: Mutex<HashMap<String, Value>>,
}

impl PageBridge {
    pub fn require_ready(&self, message: &str) -> Result<(), ToolError> {
        if self.frontend_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        Err(ToolError {
            code: "FRONTEND_NOT_READY",
            message: message.into(),
        })
    }

    /// The page is gone: every wait for it ends now.
    pub fn abandon(&self) {
        self.frontend_ready.store(false, Ordering::Release);
        // Dropping a sender ends its waiter, whose guard then frees the slot.
        fn forget<T>(map: &Mutex<HashMap<String, T>>) {
            let dropped = map.lock().map(|mut map| std::mem::take(&mut *map));
            drop(dropped);
        }
        forget(&self.pending);
        forget(&self.identify_pending);
        forget(&self.search_ui_pending);
        forget(&self.search_control_pending);
        forget(&self.player_panel_pending);
        forget(&self.ui_navigation_pending);
    }

    pub fn complete_layout_request(
        &self,
        id: &str,
        report: Value,
        decorate: impl FnOnce(&mut Value),
    ) {
        if let Some(operation_id) = id
            .strip_prefix("release-download:")
            .or_else(|| id.strip_prefix("local-playlist-download:"))
        {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(operation_id) {
                    if matches!(
                        operation["status"].as_str(),
                        Some("completed" | "cancelled" | "busy" | "empty" | "failed")
                    ) {
                        return;
                    }
                    let receipt = sanitize_release_download_receipt(&report).unwrap_or_else(|_| json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]}));
                    let status = receipt["status"].as_str().unwrap_or("failed").to_owned();
                    operation["receipt"] = receipt;
                    operation["status"] = json!(status);
                }
            }
            return;
        }
        let result = if id.starts_with("queue-ui:") {
            sanitize_queue_ui_result(report)
        } else if id.starts_with("webview-media:") {
            sanitize_webview_media_inspection(report)
        } else {
            sanitize_playback_layout(report).map(|mut report| {
                decorate(&mut report);
                report
            })
        }
        .map_err(|error| error.message);
        if let Ok(mut pending) = self.pending.lock() {
            if let Some(tx) = pending.remove(id) {
                let _ = tx.send(result);
            }
        }
    }

    /// Asks the page for its layout report and waits for it.
    pub async fn inspect_playback_layout(
        &self,
        events: &dyn EventSink,
    ) -> Result<Value, ToolError> {
        self.require_ready("The player UI is not ready")?;
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ToolError::failed("Player layout inspection is unavailable"))?
            .insert(id.clone(), tx);
        let _pending_guard = PendingPlaybackGuard::new(self, id.clone());
        if let Err(error) = try_emit(
            events,
            "automation-inspect-playback-layout",
            json!({"requestId":id}),
        ) {
            self.remove_pending_playback(&id);
            return Err(ToolError::failed(error.to_string()));
        }
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(layout))) => Ok(layout),
            Ok(Ok(Err(error))) => Err(ToolError::failed(error)),
            Ok(Err(_)) => Err(ToolError::failed("Player layout response channel closed")),
            Err(_) => {
                self.remove_pending_playback(&id);
                Err(ToolError {
                    code: "TIMEOUT",
                    message: "Player layout inspection timed out".into(),
                })
            }
        }
    }

    pub fn complete_player_panel_request(&self, id: &str, panel: &str, status: &str) {
        let pending = self
            .player_panel_pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_player_panel_completion(pending.panel, panel, status);
            let _ = pending.tx.send(result);
        }
        if let Ok(mut active) = self.player_panel_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
    }

    pub async fn interact_queue_ui(
        &self,
        events: &dyn EventSink,
        data: Option<&Path>,
        playback: Option<&Arc<PlaybackService>>,
        arguments: &Value,
    ) -> Result<Value, ToolError> {
        let action = parse_queue_ui_action(arguments)?;
        let data = data.ok_or_else(|| ToolError::failed("App data is unavailable"))?;
        if !queue_ui_profile_allowed(data) {
            return Err(ToolError {
                code: "ISOLATED_PROFILE_REQUIRED",
                message: "Queue UI verification requires a marked isolated profile".into(),
            });
        }
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "Player UI is not ready".into(),
            });
        }
        let playback = playback
            .filter(|p| p.native_enabled())
            .ok_or_else(|| ToolError::bad("Native paused queue required"))?;
        let before = playback.snapshot_page(0, 200);
        if !queue_ui_snapshot_valid(&before) {
            return Err(ToolError::bad(
                "Distinct paused native queue occurrences required",
            ));
        }
        let id = format!("queue-ui:{}", Uuid::new_v4());
        {
            let mut active = self
                .queue_ui_active
                .lock()
                .map_err(|_| ToolError::failed("Queue UI control unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "Queue UI interaction already pending".into(),
                });
            }
            *active = Some(id.clone());
        }
        let _guard = PendingQueueUiGuard {
            bridge: self,
            events,
            id: id.clone(),
        };
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ToolError::failed("Queue UI response unavailable"))?
            .insert(id.clone(), tx);
        try_emit(events, "automation-queue-ui",json!({"requestId":id,"action":action,"context":{"generation":before["generation"],"queueRevision":before["queueRevision"],"entryId":before["entryId"],"trackId":before["trackId"],"rowCount":before["queueTotal"]}})).map_err(|_|ToolError::failed("Queue UI dispatch unavailable"))?;
        let result = match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => result,
            Ok(Ok(Err(_))) => return Err(ToolError::failed("Queue UI completion invalid")),
            Ok(Err(_)) => return Err(ToolError::failed("Queue UI response closed")),
            Err(_) => {
                return Err(ToolError {
                    code: "TIMEOUT",
                    message: "Queue UI interaction timed out; state must be inspected before retry"
                        .into(),
                });
            }
        };
        if result["action"] != arguments["action"] || result["rowCount"] != before["queueTotal"] {
            return Err(ToolError::bad("Queue UI completion mismatched"));
        }
        let after = playback.snapshot_page(0, 200);
        let mut expected = before["queueEntryIds"].as_array().unwrap().clone();
        let moves = result["acknowledgedMoves"].as_array().unwrap();
        for movement in moves {
            let entry = expected.remove(movement["from"].as_u64().unwrap() as usize);
            expected.insert(movement["to"].as_u64().unwrap() as usize, entry);
        }
        if !queue_ui_snapshot_valid(&after)
            || after["generation"] != before["generation"]
            || after["entryId"] != before["entryId"]
            || after["position"] != before["position"]
            || after["volume"] != before["volume"]
            || after["queueEntryIds"].as_array() != Some(&expected)
            || after["queueRevision"].as_u64()
                != before["queueRevision"]
                    .as_u64()
                    .and_then(|r| r.checked_add(moves.len() as u64))
        {
            return Err(ToolError {
                code: "STALE_QUEUE_UI",
                message: "Queue changed during interaction; partial mutation is possible, inspect before retry".into(),
            });
        }
        Ok(result)
    }

    pub async fn set_player_panel(
        &self,
        events: &dyn EventSink,
        panel: PlayerPanel,
    ) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .player_panel_active
                .lock()
                .map_err(|_| ToolError::failed("Player panel control is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A player panel request is already running".into(),
                });
            }
            self.player_panel_pending
                .lock()
                .map_err(|_| ToolError::failed("Player panel control is unavailable"))?
                .insert(id.clone(), PendingPlayerPanel { tx, panel });
            *active = Some(id.clone());
        }
        let _guard = PendingPlayerPanelGuard {
            pending: &self.player_panel_pending,
            active: &self.player_panel_active,
            id: id.clone(),
        };
        try_emit(
            events,
            "automation-player-panel",
            json!({"requestId":id,"panel":panel.as_str()}),
        )
        .map_err(|error| ToolError::failed(error.to_string()))?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(_))) => Err(ToolError::failed("Player panel response was invalid")),
            Ok(Err(_)) => Err(ToolError::failed("Player panel response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Player panel request timed out".into(),
            }),
        }
    }

    pub fn complete_ui_navigation_request(
        &self,
        id: &str,
        destination: &str,
        status: &str,
        release_revision: Option<&str>,
        track_count: Option<usize>,
        collection_revision: Option<&str>,
        classical_page: Option<&Value>,
        navigation_timings: Option<&Value>,
    ) {
        let pending = self
            .ui_navigation_pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_ui_navigation_completion(&pending.target, destination, status)
                .and_then(|mut result| {
                    if matches!(pending.target, UiNavigationTarget::CatalogRelease(_, _))
                        && status == "complete"
                    {
                        let revision = release_revision
                            .filter(|value| !value.is_empty() && value.len() <= 128)
                            .ok_or_else(|| {
                                "Catalog release completion omitted its loaded revision".to_string()
                            })?;
                        let count = track_count
                            .filter(|value| *value > 0 && *value <= 500)
                            .ok_or_else(|| {
                                "Catalog release completion omitted a valid track count".to_string()
                            })?;
                        result["releaseRevision"] = json!(revision);
                        result["trackCount"] = json!(count);
                    }
                    if matches!(pending.target, UiNavigationTarget::LocalPlaylist(_))
                        && status == "complete"
                    {
                        let count = track_count
                            .filter(|value| *value <= MAX_LOCAL_PLAYLIST_NAVIGATION_ROWS)
                            .ok_or_else(|| {
                                "Local playlist completion omitted a valid track count".to_string()
                            })?;
                        let revision = collection_revision
                            .filter(|value| {
                                validate_playlist_navigation_revision(value, count).is_ok()
                            })
                            .ok_or_else(|| {
                                "Local playlist completion omitted its matching collection revision"
                                    .to_string()
                            })?;
                        result["collectionRevision"] = json!(revision);
                        result["trackCount"] = json!(count);
                    }
                    if matches!(
                        pending.target,
                        UiNavigationTarget::LibraryComposer(_) | UiNavigationTarget::LibraryWork(_)
                    ) && status == "complete"
                    {
                        result["classicalPage"] = classical_page
                            .and_then(sanitize_classical_page)
                            .ok_or_else(|| {
                                "Composer page completion omitted the opened composer".to_string()
                            })?;
                    }
                    if status == "complete" {
                        if let Some(timings) =
                            navigation_timings.and_then(sanitize_navigation_timings)
                        {
                            result["navigationTimings"] = timings;
                        }
                    }
                    Ok(result)
                });
            if let Ok(mut active) = self.ui_navigation_active.lock() {
                if active.as_deref() == Some(id) {
                    *active = None;
                }
            }
            let _ = pending.tx.send(result);
        }
    }

    pub async fn navigate_ui(
        &self,
        events: &dyn EventSink,
        store: &Store,
        target: UiNavigationTarget,
    ) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        if let UiNavigationTarget::LocalPlaylist(collection_id) = &target {
            let exists = store
                .list_collections()
                .map_err(|_| ToolError::failed("Could not validate local playlist"))?
                .iter()
                .any(|collection| collection.id == *collection_id);
            if !exists {
                return Err(ToolError::bad("Saved local playlist was not found"));
            }
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .ui_navigation_active
                .lock()
                .map_err(|_| ToolError::failed("UI navigation is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A UI navigation request is already running".into(),
                });
            }
            self.ui_navigation_pending
                .lock()
                .map_err(|_| ToolError::failed("UI navigation is unavailable"))?
                .insert(
                    id.clone(),
                    PendingUiNavigation {
                        tx,
                        target: target.clone(),
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingUiNavigationGuard {
            events: events,
            pending: &self.ui_navigation_pending,
            active: &self.ui_navigation_active,
            id: id.clone(),
            resolved: false,
        };
        try_emit(
            events,
            "automation-ui-navigation",
            json!({"requestId":id,"target":target.payload()}),
        )
        .map_err(|_| ToolError::failed("Could not deliver UI navigation request"))?;
        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(Ok(result))) => {
                guard.disarm();
                Ok(result)
            }
            Ok(Ok(Err(_))) => {
                guard.disarm();
                Err(ToolError::failed("UI navigation response was invalid"))
            }
            Ok(Err(_)) => {
                guard.disarm();
                Err(ToolError::failed("UI navigation response channel closed"))
            }
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "UI navigation timed out".into(),
            }),
        }
    }

    pub fn complete_search_ui_request(
        &self,
        id: &str,
        status: &str,
        source_id: &str,
        kind: &str,
        result_counts: &Value,
        source_coverage: Option<&Value>,
        error_code: Option<&str>,
    ) {
        let pending = self
            .search_ui_pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_search_ui_completion_with_coverage(
                &pending.source_id,
                &pending.kind,
                status,
                source_id,
                kind,
                result_counts,
                error_code,
                source_coverage,
            );
            let _ = pending.tx.send(result);
        }
    }

    pub fn complete_search_control_request(&self, id: &str, result: &Value) {
        let pending = self
            .search_control_pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(id));
        if let Some(pending) = pending {
            let response = if search_control_completion_expired(
                &pending.action,
                result,
                pending.expires_at_ms,
                search_control_now_ms(),
            ) {
                Ok(json!({"status":"expired"}))
            } else {
                sanitize_search_control_result(&pending.action, result)
            };
            let _ = pending.tx.send(response);
        }
        if let Ok(mut active) = self.search_control_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
    }

    pub async fn search_control(
        &self,
        events: &dyn EventSink,
        action: &str,
        arguments: &Value,
    ) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let mut payload = parse_search_control_arguments(action, arguments)?;
        let id = Uuid::new_v4().to_string();
        let expires_at_ms = search_control_now_ms().saturating_add(4_500);
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .search_control_active
                .lock()
                .map_err(|_| ToolError::failed("Search UI controls unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A search UI control is already pending".into(),
                });
            }
            self.search_control_pending
                .lock()
                .map_err(|_| ToolError::failed("Search UI controls unavailable"))?
                .insert(
                    id.clone(),
                    PendingSearchControl {
                        tx,
                        action: action.into(),
                        expires_at_ms,
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingSearchControlGuard {
            events: events,
            pending: &self.search_control_pending,
            active: &self.search_control_active,
            id: id.clone(),
            resolved: false,
        };
        payload["requestId"] = json!(id);
        payload["expiresAtMs"] = json!(expires_at_ms);
        try_emit(events, "automation-search-controls", payload)
            .map_err(|_| ToolError::failed("Could not deliver search UI control"))?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => {
                guard.resolved = true;
                Ok(result)
            }
            Ok(Ok(Err(_))) => Err(ToolError::failed("Search UI response was invalid")),
            Ok(Err(_)) => Err(ToolError::failed("Search UI response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Search UI control timed out; inspect state before retry".into(),
            }),
        }
    }

    pub async fn search_ui(
        &self,
        events: &dyn EventSink,
        request: SearchUiRequest,
    ) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .search_ui_active
                .lock()
                .map_err(|_| ToolError::failed("Search UI control is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A UI search request is already running".into(),
                });
            }
            self.search_ui_pending
                .lock()
                .map_err(|_| ToolError::failed("Search UI control is unavailable"))?
                .insert(
                    id.clone(),
                    PendingSearchUi {
                        tx,
                        source_id: request.source_id.clone(),
                        kind: request.kind.clone(),
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingSearchUiGuard {
            events: Some(events),
            pending: &self.search_ui_pending,
            active: &self.search_ui_active,
            id: id.clone(),
            resolved: false,
        };
        if try_emit(events,
            "automation-search-ui",
            json!({"requestId":id,"query":request.query,"sourceId":request.source_id,"kind":request.kind}),
            )
            .is_err()
        {
            return Err(ToolError::failed("Could not deliver the search request to the UI"));
        }
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(Ok(mut result))) => {
                result["requestId"] = json!(id);
                guard.disarm();
                Ok(result)
            }
            Ok(Ok(Err(_))) => {
                guard.disarm();
                Err(ToolError {
                    code: "INVALID_RESPONSE",
                    message: "Search UI returned an invalid response".into(),
                })
            }
            Ok(Err(_)) => Err(ToolError::failed("Search UI response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Search UI request timed out".into(),
            }),
        }
    }

    pub fn start_release_download(
        &self,
        events: &dyn EventSink,
        arguments: &Value,
    ) -> Result<Value, ToolError> {
        let (id, request) = prepare_release_download_request(arguments)?;
        let mut operations = self
            .release_download_operations
            .lock()
            .map_err(|_| ToolError::failed("Download operation registry unavailable"))?;
        let (operation, is_new) =
            register_release_download_operation(&mut operations, &id, request)?;
        if !is_new {
            return Ok(operation);
        }
        drop(operations);
        let mut event = operation["request"].clone();
        event["operationId"] = json!(id);
        if try_emit(events, "automation-release-download", event).is_err() {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(&id) {
                    operation["status"] = json!("failed");
                    operation["receipt"] = json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]});
                }
            }
            return Err(ToolError::failed(
                "Could not deliver release download request",
            ));
        }
        Ok(operation)
    }

    pub fn start_local_playlist_download(
        &self,
        events: &dyn EventSink,
        arguments: &Value,
    ) -> Result<Value, ToolError> {
        let (id, request) = prepare_local_playlist_download_request(arguments)?;
        let mut operations = self
            .release_download_operations
            .lock()
            .map_err(|_| ToolError::failed("Download operation registry unavailable"))?;
        let (operation, is_new) =
            register_release_download_operation(&mut operations, &id, request)?;
        if !is_new {
            return Ok(operation);
        }
        drop(operations);
        let mut event = operation["request"].clone();
        event["operationId"] = json!(id);
        if try_emit(events, "automation-local-playlist-download", event).is_err() {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(&id) {
                    operation["status"] = json!("failed");
                    operation["receipt"] = json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]});
                }
            }
            return Err(ToolError::failed(
                "Could not deliver local playlist download request",
            ));
        }
        Ok(operation)
    }

    pub fn remove_pending_playback(&self, id: &str) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(id);
        }
    }
}
