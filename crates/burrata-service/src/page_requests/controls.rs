//! Search controls, and the guards that end a request which nobody is waiting for any more.
use super::*;

pub struct PendingPlaybackGuard<'a> {
    pub pending: &'a Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    pub id: String,
}
impl<'a> PendingPlaybackGuard<'a> {
    pub fn new(bridge: &'a PageBridge, id: String) -> Self {
        Self {
            pending: &bridge.pending,
            id,
        }
    }
}
impl Drop for PendingPlaybackGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

pub struct PendingIdentifyGuard<'a> {
    pub events: &'a dyn burrata_core::event_sink::EventSink,
    pub pending: &'a Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    pub active: &'a Mutex<Option<String>>,
    pub id: String,
    pub resolved: bool,
}
impl PendingIdentifyGuard<'_> {
    pub fn disarm(&mut self) {
        self.resolved = true;
    }
}
impl Drop for PendingIdentifyGuard<'_> {
    fn drop(&mut self) {
        let was_pending = self
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&self.id))
            .is_some();
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved && was_pending {
            let _ = burrata_core::event_sink::try_emit(
                self.events,
                "automation-identify-cancelled",
                json!({"captureId":self.id}),
            );
        }
    }
}

pub struct PendingSearchUi {
    pub tx: oneshot::Sender<Result<Value, String>>,
    pub source_id: String,
    pub kind: String,
}

pub struct PendingSearchControl {
    pub tx: oneshot::Sender<Result<Value, String>>,
    pub action: String,
    pub expires_at_ms: u64,
}

pub fn parse_search_control_arguments(action: &str, arguments: &Value) -> Result<Value, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Arguments must be an object"))?;
    let allowed: &[&str] = match action {
        "inspect" | "inspect_cards" => &["offset", "limit"],
        "set_continue" => &["revision", "enabled"],
        "play" => &["revision", "occurrenceToken"],
        "open_card" => &["revision", "cardToken"],
        _ => return Err(ToolError::bad("Unknown search control")),
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(ToolError::bad("Unexpected search control argument"));
    }
    let mut payload = json!({"action":action});
    match action {
        "inspect" | "inspect_cards" => {
            let offset = match object.get("offset") {
                None => 0,
                Some(v) => v
                    .as_u64()
                    .filter(|v| *v <= 1_000_000)
                    .ok_or_else(|| ToolError::bad("offset must be an integer from 0 to 1000000"))?,
            };
            let limit = match object.get("limit") {
                None => 100,
                Some(v) => v
                    .as_u64()
                    .filter(|v| (1..=200).contains(v))
                    .ok_or_else(|| ToolError::bad("limit must be an integer from 1 to 200"))?,
            };
            payload["offset"] = json!(offset);
            payload["limit"] = json!(limit);
        }
        "set_continue" => {
            let revision = object
                .get("revision")
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad("valid revision UUID is required"))?;
            let enabled = object
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad("enabled is required"))?;
            payload["revision"] = json!(revision);
            payload["enabled"] = json!(enabled);
        }
        "play" | "open_card" => {
            let token_key = if action == "play" {
                "occurrenceToken"
            } else {
                "cardToken"
            };
            let revision = object
                .get("revision")
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad("valid revision UUID is required"))?;
            let token = object
                .get(token_key)
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad(format!("valid {token_key} is required")))?;
            payload["revision"] = json!(revision);
            payload[token_key] = json!(token);
        }
        _ => return Err(ToolError::bad("Unknown search control")),
    }
    Ok(payload)
}

pub fn search_control_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
pub fn search_control_expired(expires_at_ms: u64, now_ms: u64) -> bool {
    now_ms >= expires_at_ms
}
pub fn search_control_completion_expired(
    action: &str,
    result: &Value,
    expires_at_ms: u64,
    now_ms: u64,
) -> bool {
    let status = result.get("status").and_then(Value::as_str).unwrap_or("");
    let acted_at_ms = match (action, status) {
        ("inspect" | "inspect_cards", "ready") => {
            result.get("observedAtMs").and_then(Value::as_u64)
        }
        ("set_continue", "complete") => result.get("appliedAtMs").and_then(Value::as_u64),
        ("play" | "open_card", "dispatched") => {
            result.get("dispatchedAtMs").and_then(Value::as_u64)
        }
        _ => None,
    };
    if matches!(
        (action, status),
        ("inspect" | "inspect_cards", "ready")
            | ("set_continue", "complete")
            | ("play" | "open_card", "dispatched")
    ) {
        acted_at_ms
            .map(|time| time >= expires_at_ms)
            .unwrap_or(true)
    } else {
        search_control_expired(expires_at_ms, now_ms)
    }
}

pub fn is_control_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|i| bytes[*i] == b'-')
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| [8, 13, 18, 23].contains(&i) || b.is_ascii_hexdigit())
}

pub fn search_control_card_kind(card: &Value) -> Result<(&str, &str), String> {
    match (card["sourceId"].as_str(), card["kind"].as_str()) {
        (Some(source @ ("spotify" | "youtube")), Some("playlist")) => Ok((source, "playlist")),
        (Some("youtube"), Some("channel")) => Ok(("youtube", "channel")),
        _ => Err("invalid search card source or kind".into()),
    }
}

pub fn sanitize_search_control_result(action: &str, result: &Value) -> Result<Value, String> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing status".to_string())?;
    if matches!(status, "expired" | "unavailable") {
        return Ok(json!({"status":status}));
    }
    if matches!(status, "failed" | "invalid_request") {
        return Err("search UI action failed".into());
    }
    let revision = result
        .get("revision")
        .and_then(Value::as_str)
        .filter(|v| is_control_uuid(v))
        .ok_or_else(|| "invalid revision".to_string())?;
    match (action, status) {
        ("inspect", "ready") => {
            let query = result["query"]
                .as_str()
                .filter(|v| v.len() <= 500)
                .ok_or_else(|| "invalid query".to_string())?;
            let mode = result["mode"]
                .as_str()
                .filter(|v| matches!(*v, "online" | "library"))
                .ok_or_else(|| "invalid mode".to_string())?;
            let source = result["sourceId"]
                .as_str()
                .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v))
                .ok_or_else(|| "invalid source".to_string())?;
            let kind = result["kind"]
                .as_str()
                .filter(|v| SEARCH_UI_KINDS.contains(v))
                .ok_or_else(|| "invalid kind".to_string())?;
            if (mode == "library" && source != "library")
                || (mode == "online" && source == "library")
            {
                return Err("source/mode mismatch".into());
            }
            let total = result["total"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid total".to_string())?;
            let offset = result["offset"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid offset".to_string())?;
            let rows = result["rows"]
                .as_array()
                .filter(|v| v.len() <= 200)
                .ok_or_else(|| "invalid rows".to_string())?;
            let mut safe_rows = Vec::with_capacity(rows.len());
            for row in rows {
                let token = row["occurrenceToken"]
                    .as_str()
                    .filter(|v| is_control_uuid(v))
                    .ok_or_else(|| "invalid token".to_string())?;
                let row_source = row["sourceId"]
                    .as_str()
                    .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v) && !matches!(*v, "all" | "merged"))
                    .ok_or_else(|| "invalid row source".to_string())?;
                if !matches!(source, "all" | "merged") && row_source != source {
                    return Err("result source mismatch".into());
                }
                let title = row["title"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid title".to_string())?;
                let artist = row["artist"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid artist".to_string())?;
                let duration = match &row["durationSeconds"] {
                    Value::Null => Value::Null,
                    Value::Number(n) if n.as_f64().is_some_and(|v| v.is_finite() && v > 0.0) => {
                        json!(n.as_f64().unwrap())
                    }
                    _ => return Err("invalid duration".into()),
                };
                safe_rows.push(json!({"occurrenceToken":token,"sourceId":row_source,"title":title,"artist":artist,"durationSeconds":duration}));
            }
            let has_more = result["hasMore"]
                .as_bool()
                .ok_or_else(|| "invalid hasMore".to_string())?;
            let collecting = result["collecting"]
                .as_bool()
                .ok_or_else(|| "invalid collecting".to_string())?;
            let continuation = result["continueSearch"]
                .as_bool()
                .ok_or_else(|| "invalid continuation".to_string())?;
            let query_pending = result["queryInputPending"]
                .as_bool()
                .ok_or_else(|| "invalid query state".to_string())?;
            let mut response = json!({"status":"ready","revision":revision,"query":query,"queryInputPending":query_pending,"mode":mode,"sourceId":source,"kind":kind,"continueSearch":continuation,"total":total,"offset":offset,"hasMore":has_more,"collecting":collecting,"rows":safe_rows});
            if let Some(raw) = result.get("unavailableSourceIds") {
                let sources = raw
                    .as_array()
                    .filter(|values| values.len() < SEARCH_UI_SOURCE_IDS.len())
                    .ok_or("invalid unavailable sources")?;
                let mut unavailable = Vec::with_capacity(sources.len());
                for value in sources {
                    let id = value
                        .as_str()
                        .filter(|id| {
                            !matches!(*id, "all" | "merged") && SEARCH_UI_SOURCE_IDS.contains(id)
                        })
                        .ok_or("invalid unavailable source")?;
                    if (!matches!(source, "all" | "merged") && id != source)
                        || unavailable.contains(&id)
                    {
                        return Err("invalid unavailable source".into());
                    }
                    unavailable.push(id);
                }
                response["unavailableSourceIds"] = json!(unavailable);
            }
            Ok(response)
        }
        ("inspect_cards", "ready") => {
            let total = result["total"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid total".to_string())?;
            let offset = result["offset"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid offset".to_string())?;
            let cards = result["cards"]
                .as_array()
                .filter(|v| v.len() <= 200 && v.len() as u64 <= total.saturating_sub(offset))
                .ok_or_else(|| "invalid cards".to_string())?;
            let mut safe_cards = Vec::with_capacity(cards.len());
            for card in cards {
                let token = card["cardToken"]
                    .as_str()
                    .filter(|v| is_control_uuid(v))
                    .ok_or_else(|| "invalid card token".to_string())?;
                let (source, kind) = search_control_card_kind(card)?;
                let title = card["title"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid title".to_string())?;
                safe_cards
                    .push(json!({"cardToken":token,"sourceId":source,"kind":kind,"title":title}));
            }
            let mut response = json!({
                "status":"ready","revision":revision,"total":total,"offset":offset,
                "hasMore":offset + (cards.len() as u64) < total,"cards":safe_cards
            });
            if let Some(groups) = result.get("groups") {
                let validated = (|| -> Result<(u64, Vec<Value>), String> {
                    let group_total = result["groupTotal"]
                        .as_u64()
                        .filter(|v| *v <= 1_000_000)
                        .ok_or_else(|| "invalid group total".to_string())?;
                    let groups = groups
                        .as_array()
                        .filter(|v| {
                            v.len() <= 40 && v.len() as u64 <= group_total.saturating_sub(offset)
                        })
                        .ok_or_else(|| "invalid groups".to_string())?;
                    let read_label = |value: &Value, limit| {
                        value
                            .as_str()
                            .filter(|v| v.len() <= limit)
                            .map(str::to_owned)
                            .ok_or_else(|| "invalid group label".to_string())
                    };
                    let mut safe_groups = Vec::with_capacity(groups.len());
                    for group in groups {
                        let kind = group["kind"]
                            .as_str()
                            .filter(|kind| {
                                matches!(
                                    *kind,
                                    "track"
                                        | "artist"
                                        | "album"
                                        | "video"
                                        | "set"
                                        | "playlist"
                                        | "profile"
                                        | "channel"
                                )
                            })
                            .ok_or_else(|| "invalid group kind".to_string())?;
                        let count = group["memberCount"]
                            .as_u64()
                            .filter(|count| (1..=1_000_000).contains(count))
                            .ok_or_else(|| "invalid group member count".to_string())?;
                        let members = group["members"]
                            .as_array()
                            .filter(|members| members.len() as u64 == count.min(24))
                            .ok_or_else(|| "invalid group members".to_string())?;
                        let mut safe_members = Vec::with_capacity(members.len());
                        for member in members {
                            let source = member["sourceId"]
                                .as_str()
                                .filter(|source| {
                                    (SEARCH_UI_SOURCE_IDS.contains(source)
                                        || matches!(*source, "beatport" | "traxsource"))
                                        && !matches!(*source, "all" | "merged")
                                })
                                .ok_or_else(|| "invalid member source".to_string())?;
                            safe_members.push(
                                json!({"sourceId":source,"title":read_label(&member["title"], 160)?,
                                "subtitle":read_label(&member["subtitle"], 160)?}),
                            );
                        }
                        safe_groups.push(
                            json!({"kind":kind,"title":read_label(&group["title"], 300)?,
                            "memberCount":count,"members":safe_members}),
                        );
                    }
                    Ok((group_total, safe_groups))
                })();
                match validated {
                    Ok((group_total, groups)) => {
                        response["groupTotal"] = json!(group_total);
                        response["groupsHaveMore"] =
                            json!(offset + (groups.len() as u64) < group_total);
                        response["groups"] = json!(groups);
                    }
                    Err(_) => response["groupsError"] = json!("invalid_group_membership"),
                }
            }
            Ok(response)
        }
        ("open_card", "dispatched") => {
            let (source, kind) = search_control_card_kind(result)?;
            Ok(json!({"status":"dispatched","revision":revision,"sourceId":source,"kind":kind}))
        }
        ("open_card", "stale") => Ok(json!({"status":"stale","revision":revision})),
        ("set_continue", "complete") => {
            let enabled = result["enabled"]
                .as_bool()
                .ok_or_else(|| "invalid preference".to_string())?;
            Ok(json!({"status":"complete","revision":revision,"enabled":enabled}))
        }
        ("set_continue", "stale") => Ok(json!({"status":"stale","revision":revision})),
        ("play", "dispatched") => {
            let source = result["sourceId"]
                .as_str()
                .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v) && !matches!(*v, "all" | "merged"))
                .ok_or_else(|| "invalid source".to_string())?;
            Ok(json!({"status":"dispatched","revision":revision,"sourceId":source}))
        }
        ("play", "stale") => Ok(json!({"status":"stale","revision":revision})),
        _ => Err("unexpected search control completion".into()),
    }
}

pub struct PendingSearchControlGuard<'a> {
    pub events: &'a dyn burrata_core::event_sink::EventSink,
    pub pending: &'a Mutex<HashMap<String, PendingSearchControl>>,
    pub active: &'a Mutex<Option<String>>,
    pub id: String,
    pub resolved: bool,
}

impl Drop for PendingSearchControlGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            let _ = burrata_core::event_sink::try_emit(
                self.events,
                "automation-search-controls-cancelled",
                json!({"requestId":self.id}),
            );
        }
    }
}

pub struct PendingSearchUiGuard<'a> {
    pub events: Option<&'a dyn burrata_core::event_sink::EventSink>,
    pub pending: &'a Mutex<HashMap<String, PendingSearchUi>>,
    pub active: &'a Mutex<Option<String>>,
    pub id: String,
    pub resolved: bool,
}

impl PendingSearchUiGuard<'_> {
    pub fn disarm(&mut self) {
        self.resolved = true;
    }
}

impl Drop for PendingSearchUiGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            if let Some(events) = self.events {
                let _ = burrata_core::event_sink::try_emit(
                    events,
                    "automation-search-ui-cancelled",
                    json!({"requestId":self.id}),
                );
            }
        }
    }
}

pub struct PendingPlayerPanel {
    pub tx: oneshot::Sender<Result<Value, String>>,
    pub panel: PlayerPanel,
}
pub struct PendingUiNavigation {
    pub tx: oneshot::Sender<Result<Value, String>>,
    pub target: UiNavigationTarget,
}

pub struct PendingUiNavigationGuard<'a> {
    pub events: &'a dyn burrata_core::event_sink::EventSink,
    pub pending: &'a Mutex<HashMap<String, PendingUiNavigation>>,
    pub active: &'a Mutex<Option<String>>,
    pub id: String,
    pub resolved: bool,
}
impl PendingUiNavigationGuard<'_> {
    pub fn disarm(&mut self) {
        self.resolved = true;
    }
}
impl Drop for PendingUiNavigationGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            let _ = burrata_core::event_sink::try_emit(
                self.events,
                "automation-ui-navigation-cancelled",
                json!({"requestId":self.id}),
            );
        }
    }
}

pub struct PendingPlayerPanelGuard<'a> {
    pub pending: &'a Mutex<HashMap<String, PendingPlayerPanel>>,
    pub active: &'a Mutex<Option<String>>,
    pub id: String,
}

impl Drop for PendingPlayerPanelGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
    }
}
