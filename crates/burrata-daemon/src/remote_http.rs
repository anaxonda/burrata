//! The HTTPS listener's routes: the same automation API as [`crate::http`],
//! for network clients.
//!
//! Differences from the loopback listener: the discovery tokens are not
//! accepted (only minted device tokens), there is no `Origin` rule (tokens are
//! sent explicitly, never ambient), the token's tier and the remote policy
//! ([`crate::remote`]) filter listings and gate calls, deletions are two-step,
//! the event streams are stripped of local paths and private URLs, and every
//! call is audited with the token's name. `/v1/tokens` is not mounted.
use crate::{
    remote::{Confirmations, RemotePolicy, Verdict},
    service::DaemonService,
    tokens::{Device, Tier, TokenStore},
};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use burrata_service::{
    catalog, envelope, envelope::ToolCall, events::EventBus, events_http,
    tracks::strip_host_track_state, CommandError, ErrorCode, Principal, Request,
};
use serde_json::{json, Value};
use std::sync::Arc;

mod budget;
mod saves;

const REQUEST_BODY_LIMIT: usize =
    burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 64 * 1024;

/// The gated, audited device-token API. One instance is shared by the network
/// listener and by the loopback listener's cookie sessions, so both apply the
/// same tiers, remote-manage rule and confirmation store.
#[derive(Clone)]
pub struct RemoteState {
    service: Arc<DaemonService>,
    devices: Arc<TokenStore>,
    policy: RemotePolicy,
    confirmations: Arc<Confirmations>,
    signer: Arc<crate::stream::StreamSigner>,
    budgets: Arc<budget::GuestBudgets>,
    saves: Arc<saves::Saves>,
    lan_guests: bool,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
}

impl RemoteState {
    pub fn new(
        service: Arc<DaemonService>,
        devices: Arc<TokenStore>,
        policy: RemotePolicy,
        signer: Arc<crate::stream::StreamSigner>,
    ) -> Self {
        crate::stream::install_guest_ai_gate(&service, &devices);
        Self {
            service,
            devices,
            signer,
            policy,
            confirmations: Arc::new(Confirmations::default()),
            budgets: Arc::default(),
            saves: Arc::default(),
            lan_guests: false,
            shutdown: None,
        }
    }

    pub(crate) fn for_lan_guests(mut self) -> Self {
        if !self.lan_guests {
            self.signer = Arc::new(crate::stream::StreamSigner::for_lan_guests(
                self.devices.clone(),
            ));
            self.lan_guests = true;
        }
        self
    }

    pub fn service(&self) -> &Arc<DaemonService> {
        &self.service
    }

    pub fn signer(&self) -> &Arc<crate::stream::StreamSigner> {
        &self.signer
    }

    pub(crate) fn may_view_linked_album_source(&self, device: &Device, loopback: bool) -> bool {
        self.policy.may_view_linked_album_source(device, loopback)
    }

    pub(crate) fn closed_session(&self, headers: &HeaderMap) -> bool {
        if !browser_origin_ok(headers) {
            return false;
        }
        let token = match bearer(headers) {
            Some(token) if !self.lan_guests => Some(token.to_owned()),
            Some(_) => None,
            None => crate::web::session_cookie(headers),
        };
        token.is_some_and(|t| self.devices.closed_token(&t, self.lan_guests))
    }

    pub fn device(&self, headers: &HeaderMap) -> Option<Device> {
        device(self, headers)
    }
}

impl RemoteState {
    /// Runs `work` in one slot of a guest's request budget, the same one its tool calls use.
    /// None: the guest has no slot left.
    pub(crate) async fn within_guest_budget<T>(
        &self,
        device_id: &str,
        work: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        let _slot = self.budgets.regular.acquire(device_id, false).await?;
        Some(work.await)
    }
}

/// Track rows as a guest is given them: no file paths and none of the host's state.
pub(crate) fn guest_track_rows(rows: Vec<Value>) -> Value {
    let mut projected = json!({ "items": rows });
    project_scoped_guest_library_response("list_tracks_page", &mut projected);
    strip_host_track_state(&mut projected);
    projected
}

pub fn router(bus: Arc<EventBus>, state: RemoteState) -> Router {
    router_with_shutdown(bus, state, None)
}

/// [`router`] whose event connections (including upgraded WebSockets, which
/// outlive their HTTP connection task) also end when `shutdown` turns true.
pub fn router_with_shutdown(
    bus: Arc<EventBus>,
    state: RemoteState,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
) -> Router {
    let mut state = state;
    state.shutdown = shutdown.clone();
    let events_state = state.clone();
    // Streaming accepts device tokens, cookie sessions and signed links.
    let stream_service = state.service.clone();
    let stream_auth = if state.lan_guests {
        crate::stream::lan_guest_authorizer(state.devices.clone())
    } else {
        crate::stream::device_authorizer(state.devices.clone())
    };
    let stream_signer = state.signer.clone();
    let auth: events_http::Authenticator = Arc::new(move |headers| {
        browser_origin_ok(headers) && device(&events_state, headers).is_some()
    });
    let revocation = revocation_watch_until(state.clone(), shutdown);
    let scoper = guest_event_scoper(state.clone());
    let album_access: events_http::Authenticator = {
        let state = state.clone();
        Arc::new(move |headers: &HeaderMap| {
            device(&state, headers)
                .as_ref()
                .is_some_and(|device| state.may_view_linked_album_source(device, false))
        })
    };
    Router::new()
        .route("/automation/tools", get(list_tools))
        .route("/automation/call", post(call_tool))
        .route("/v1/tools", get(list_tools))
        .route("/v1/call", post(call_tool))
        .route("/v1/commands", get(list_commands))
        .with_state(state)
        .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT))
        .merge(events_http::router_with_album_source_access(
            bus,
            auth,
            events_http::HEARTBEAT,
            events_http::Privacy::Remote,
            Some(revocation),
            Some(scoper),
            album_access,
        ))
        .merge(crate::stream::router(
            stream_service,
            stream_auth,
            stream_signer,
        ))
}

/// Guests see only the events their permissions allow (see
/// [`crate::guest_access::guest_may_see_event`]); owners and paired devices are unrestricted.
fn guest_event_scoper(state: RemoteState) -> events_http::Scoper {
    Arc::new(move |headers| {
        let device = if browser_origin_ok(headers) {
            device(&state, headers)?
        } else {
            return None;
        };
        if !device.is_guest() {
            return None;
        }
        let party = device.is_party_guest();
        let devices = state.devices.clone();
        let id = device.id.clone();
        let current = move || {
            if party {
                None
            } else {
                devices.listening_guest_permissions(&id).flatten()
            }
        };
        let read = current.clone();
        let allow = Arc::new(
            move |message: &burrata_service::events::BusMessage| match message {
                burrata_service::events::BusMessage::Event(event) => {
                    crate::guest_access::guest_may_see_event(read().as_ref(), party, &event.name)
                }
                burrata_service::events::BusMessage::Lagged { .. } => true,
            },
        );
        // Snapshot at subscription so even a grant before the first tick is noticed.
        let last = std::sync::Mutex::new(current());
        let poll = Arc::new(move || {
            let now = current();
            let mut last = last.lock().ok()?;
            let changed = *last != now;
            *last = now;
            changed.then(|| events_http::synthetic("guest-permissions-changed", json!({})))
        });
        Some(events_http::EventScope {
            allow,
            // Every listening guest reads the same playback fields, from calls and events.
            playback_fields: Some(crate::party::GUEST_PLAYBACK_FIELDS),
            poll: Some(poll),
            ended: events_http::synthetic("guest-access-ended", json!({"reason": "ended"})),
        })
    })
}

/// Event connections end the moment their device is revoked or expires.
pub fn revocation_watch(state: RemoteState) -> events_http::Revocation {
    revocation_watch_until(state, None)
}

type Gone = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// A future that resolves when the device is no longer live. A credential
/// that cannot be resolved now (revoked or expired between the middleware's
/// check and this one, or a foreign origin) is gone already: never `None`,
/// which means "cannot be revoked".
pub(crate) fn watch_device(
    devices: &Arc<crate::tokens::TokenStore>,
    device: Option<Device>,
) -> Gone {
    match device {
        Some(device) => {
            let devices = devices.clone();
            Box::pin(async move { devices.wait_revoked(&device.id).await })
        }
        None => Box::pin(async {}),
    }
}

fn revocation_watch_until(
    state: RemoteState,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
) -> events_http::Revocation {
    Arc::new(move |headers| {
        let device = if browser_origin_ok(headers) {
            device(&state, headers)
        } else {
            None
        };
        let gone = watch_device(&state.devices, device);
        Some(match shutdown.clone() {
            Some(mut stop) => Box::pin(async move {
                tokio::select! {
                    _ = gone => {}
                    _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => {}
                }
            }),
            None => gone,
        })
    })
}

/// A cookie credential (no bearer) must not come from a foreign origin; this
/// covers event streams and WebSocket upgrades, which browsers send an
/// `Origin` for when cross-origin.
fn browser_origin_ok(headers: &HeaderMap) -> bool {
    bearer(headers).is_some() || crate::web::same_origin(headers)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn device(state: &RemoteState, headers: &HeaderMap) -> Option<Device> {
    call_device(state, headers).filter(|d| d.tier != crate::tokens::Tier::Downloads)
}

fn call_device(state: &RemoteState, headers: &HeaderMap) -> Option<Device> {
    let device = if state.lan_guests {
        if headers.contains_key(header::AUTHORIZATION) {
            return None;
        }
        state
            .devices
            .authenticate_lan_guest(&crate::web::session_cookie(headers)?)
    } else {
        match bearer(headers) {
            Some(token) => state.devices.authenticate(token),
            None => state
                .devices
                .authenticate(&crate::web::session_cookie(headers)?),
        }
    }?;
    (!device.is_party_guest() || state.service.party.touch(&device.id)).then_some(device)
}

fn unauthorized_list() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(envelope::unauthorized_list_body()),
    )
}

// Only the owner's browser session may refuse a playback choice without manage access.
pub(crate) fn browser_rejection(local: bool, device: &Device, tool: &str) -> bool {
    tool == "reject_ai_match"
        && local
        && device.device_type == crate::device_access::DeviceType::Browser
        && crate::stream::owner_diagnostics(device)
}

fn listing(
    state: &RemoteState,
    headers: &HeaderMap,
    detailed: bool,
    loopback: bool,
) -> (StatusCode, Json<Value>) {
    let Some(device) = device(state, headers) else {
        return unauthorized_list();
    };
    let embedded = crate::remote::is_embedded_local(&device, loopback);
    let tools: Vec<Value> = catalog::registry()
        .list()
        .iter()
        .filter(|spec| {
            state.service.lists(spec, embedded)
                && (state.policy.visible_to(&device, spec)
                    || browser_rejection(bearer(headers).is_none(), &device, &spec.name))
        })
        .map(|spec| {
            if detailed {
                spec.command_definition()
            } else {
                spec.tool_definition()
            }
        })
        .collect();
    (StatusCode::OK, Json(json!({"tools":tools})))
}

async fn list_tools(State(state): State<RemoteState>, headers: HeaderMap) -> impl IntoResponse {
    listing(&state, &headers, false, false)
}

async fn list_commands(State(state): State<RemoteState>, headers: HeaderMap) -> impl IntoResponse {
    listing(&state, &headers, true, false)
}

/// `/v1/tools` and `/v1/commands` for the loopback listener's cookie sessions.
pub fn listing_response(
    state: &RemoteState,
    headers: &HeaderMap,
    detailed: bool,
) -> (StatusCode, Json<Value>) {
    listing(state, headers, detailed, true)
}

fn principal_for(device: &Device, tool: &str) -> Principal {
    // A party guest's token is read-only, but the party tools it may call
    // are control-scoped (the policy gate already allowed exactly those).
    if (device.is_party_guest() && crate::party::is_guest_tool(tool))
        || (tool == "device_sync_peer" && device.connections_only_sync())
    {
        Principal::Full
    } else if device.tier == Tier::Read {
        Principal::ReadOnly
    } else {
        Principal::Full
    }
}

fn playlist_write_denied() -> CommandError {
    CommandError::new(
        ErrorCode::TokenScopeDenied,
        "Guests can only edit shared tracks in permitted playlists",
    )
}

/// The gate has already checked the edit grant and argument shape. Validate
/// the whole batch before caching any provider result or dispatching an edit.
async fn check_guest_playlist_edit(
    state: &RemoteState,
    device: &Device,
    perms: &crate::guest_access::GuestPermissions,
    call: &ToolCall,
    dry_run: bool,
) -> Result<(), CommandError> {
    let args = &call.arguments;
    let id = args
        .get("playlistId")
        .or_else(|| args.get("collectionId"))
        .and_then(Value::as_str)
        .ok_or_else(playlist_write_denied)?
        .to_owned();
    let store = state.service.ctx.store.clone();
    let eligible = tokio::task::spawn_blocking(move || store.shared_playlist_ids(Some(&[id])))
        .await
        .map_err(|_| playlist_write_denied())?
        .map_err(|_| playlist_write_denied())?;
    if eligible.is_empty() {
        return Err(playlist_write_denied());
    }
    if matches!(
        call.name.as_str(),
        "move_playlist_entry" | "remove_playlist_entries"
    ) {
        return Ok(());
    }
    let ids = args["trackIds"]
        .as_array()
        .ok_or_else(playlist_write_denied)?;
    let mut seen = std::collections::HashSet::new();
    let mut tracks = Vec::new();
    for value in ids {
        let id = value.as_str().ok_or_else(playlist_write_denied)?;
        if !seen.insert(id) {
            continue;
        }
        let track = crate::stream::authorize_guest_stream(
            &state.service.ctx,
            &state.devices,
            Some(device),
            id,
            false,
            true,
        )
        .await
        .map_err(|_| playlist_write_denied())?
        .shared()
        .filter(|track| track.id == id)
        .ok_or_else(playlist_write_denied)?;
        tracks.push(track);
    }
    let store = state.service.ctx.store.clone();
    let set_membership = call.name == "add_tracks_to_playlist";
    let (missing, canonical) = tokio::task::spawn_blocking(move || {
        let mut missing = Vec::new();
        let mut canonical = std::collections::HashSet::new();
        for track in tracks {
            if let Some(row) = store.get_track(&track.id)? {
                if row.id != track.id
                    || row.provider != track.provider
                    || row.provider_id != track.provider_id
                    || row.source_url != track.source_url
                {
                    return Err("Listing changed".to_owned());
                }
                if set_membership {
                    let recording = store.recording_id(&track.id)?;
                    if recording != track.id {
                        canonical.insert(recording);
                    }
                }
            } else if matches!(track.provider.as_str(), "jellyfin" | "subsonic") {
                missing.push(track);
            } else {
                return Err("Listing unavailable".to_owned());
            }
        }
        Ok((missing, canonical))
    })
    .await
    .map_err(|_| playlist_write_denied())?
    .map_err(|_| playlist_write_denied())?;
    // Set-based playlists expose a merged recording's canonical listing.
    // Permission for one occurrence does not automatically cover that listing.
    for id in canonical {
        if !seen.contains(id.as_str())
            && !matches!(
                crate::stream::authorize_guest_stream(
                    &state.service.ctx, &state.devices, Some(device), &id, false, true,
                ).await.ok().and_then(crate::stream::StreamGrant::shared), Some(track) if track.id == id
            )
        {
            return Err(playlist_write_denied());
        }
    }
    if !dry_run && args.get("dryRun").is_none_or(|dry| dry == false) && !missing.is_empty() {
        if state.devices.guest_permissions(&device.id).as_ref() != Some(perms)
            || !missing
                .iter()
                .all(|track| perms.shares_media_server(&track.provider))
        {
            return Err(playlist_write_denied());
        }
        // Only server-resolved media listings are cached. Never overwrite
        // saved metadata or accept a track body supplied by the guest.
        let store = state.service.ctx.store.clone();
        tokio::task::spawn_blocking(move || {
            store.cache_missing_tracks(&missing)?;
            // A concurrent writer may already have inserted the same key.
            // Never dispatch against a different listing or recording.
            for track in missing {
                if !store.get_track(&track.id)?.is_some_and(|row| {
                    row.id == track.id
                        && row.provider == track.provider
                        && row.provider_id == track.provider_id
                        && row.source_url == track.source_url
                }) || store.recording_id(&track.id)? != track.id
                {
                    return Err("Listing changed".to_owned());
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| playlist_write_denied())?
        .map_err(|_| playlist_write_denied())?;
    }
    Ok(())
}

/// A playlist read by a guest: the rows the guest may be shown. Filtering and
/// sorting then run over these rows alone, never over stored details they do not
/// carry. An entry added by a guest shows the host's row only when the host
/// shares that listing some other way, else the public result.
async fn guest_playlist_view(
    state: &RemoteState,
    perms: &crate::guest_access::GuestPermissions,
    call: &ToolCall,
) -> Result<
    std::collections::HashMap<String, burrata_service::handlers::GuestPlaylistRows>,
    CommandError,
> {
    use burrata_service::handlers::{GuestPlaylistRows, GuestRow};
    let mut view = std::collections::HashMap::new();
    // The argument each handler reads, and no other: a second id must not
    // decide which playlist gets checked.
    let key = match call.name.as_str() {
        "get_playlist" => "playlistId",
        "list_tracks_page"
        | "ui_list_tracks_page"
        | "preview_portable_playlist_export"
        | "render_portable_playlist_export" => "collectionId",
        _ => return Ok(view),
    };
    // The handlers trim ids.
    let Some(id) = call.arguments[key].as_str().map(|id| id.trim().to_owned()) else {
        return Ok(view);
    };
    let failed = || CommandError::failed("Could not read the playlist");
    let ctx = &state.service.ctx;
    let store = ctx.store.clone();
    let key = id.clone();
    // Track pages are hydrated by their handler, row by row as shown; only
    // what a guest added is read here, to decide what may be shown of it.
    if matches!(
        call.name.as_str(),
        "list_tracks_page" | "ui_list_tracks_page"
    ) {
        let (entries, marked, added) = tokio::task::spawn_blocking(move || {
            // Entries first: a guest's entry is marked before it is added.
            let entries = store.collection_entries(&key)?;
            let marked = store.guest_playlist_entry_ids(&key)?;
            let added: Vec<_> = entries
                .iter()
                .filter(|entry| marked.contains(&entry.track_id))
                .cloned()
                .collect();
            let added = store.collection_entry_tracks(&added)?;
            Ok::<_, String>((entries, marked, added))
        })
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())?;
        let mut added = added.into_iter().peekable();
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            if !marked.contains(&entry.track_id) {
                rows.push(GuestRow::Stored(entry));
            } else if let Some(track) = added.next_if(|track| track.id == entry.track_id) {
                rows.extend(
                    guest_added_row(state, perms, track)
                        .await?
                        .map(|track| GuestRow::Shown(Box::new(track))),
                );
            }
        }
        view.insert(id, GuestPlaylistRows::SourceOrder(rows));
        return Ok(view);
    }
    let (marked, tracks) = tokio::task::spawn_blocking(move || {
        let marked = store.guest_playlist_entry_ids(&key)?;
        let tracks = store.list_tracks("collection", Some(&key))?;
        Ok::<_, String>((marked, tracks))
    })
    .await
    .map_err(|_| failed())?
    .map_err(|_| failed())?;
    let mut rows = Vec::with_capacity(tracks.len());
    for track in tracks {
        if !marked.contains(&track.id) {
            rows.push(track);
        } else {
            rows.extend(guest_added_row(state, perms, track).await?);
        }
    }
    view.insert(id, GuestPlaylistRows::All(rows));
    Ok(view)
}

/// What a guest is shown for an entry that a guest added: the host's row when
/// the host shares that listing some other way, else the public result, if any.
async fn guest_added_row(
    state: &RemoteState,
    perms: &crate::guest_access::GuestPermissions,
    track: burrata_core::models::Track,
) -> Result<Option<burrata_core::models::Track>, CommandError> {
    let ctx = &state.service.ctx;
    if perms.shares_media_server(&track.provider)
        || crate::stream::guest_has_shared_listing(ctx, perms, &track.id).await
    {
        return Ok(Some(track));
    }
    let failed = || CommandError::failed("Could not read the playlist");
    let store = ctx.store.clone();
    tokio::task::spawn_blocking(move || match store.public_catalog_track(&track.id)? {
        Some(row) => Ok::<_, String>(Some(row)),
        // The listing is gone: the row stays, by name, and playing it looks it up again.
        None => store.guest_entry_names(&track.id),
    })
    .await
    .map_err(|_| failed())?
    .map_err(|_| failed())
}

fn party_denied() -> CommandError {
    CommandError::new(
        ErrorCode::TokenScopeDenied,
        "The host has not shared this with guests",
    )
}

/// The call after the gate: dispatch (or the first step of a deletion).
#[allow(clippy::too_many_arguments)]
async fn gated_call(
    slot: &mut Option<budget::Slot>,
    state: &RemoteState,
    device: &Device,
    call: &ToolCall,
    dry_run: bool,
    idempotency_key: Option<String>,
    local: bool,
    loopback: bool,
) -> Result<Value, CommandError> {
    // A download link must terminate at a standalone daemon. Never
    // forward a network request through another desktop's paired profile.
    if (call.name == "download_on_server"
        || (call.name == "list_download_operations" && call.arguments["linked"] == true))
        && state.service.ctx.downloads.destination() != "server"
    {
        return Err(CommandError::invalid_argument(
            "Pair a standalone download server",
        ));
    }
    if device.tier == Tier::Downloads
        && call.name == "list_download_operations"
        && call.arguments["linked"] != true
    {
        return Err(CommandError::invalid_argument(
            "Download links require linked=true",
        ));
    }
    let confirmation = call.confirmation()?;
    if idempotency_key
        .as_ref()
        .is_some_and(|key| key.len() + device.id.len() + 1 > burrata_service::IDEMPOTENCY_KEY_MAX)
    {
        return Err(CommandError::invalid_argument(
            "idempotencyKey is too long for a network client (at most 119 characters)",
        ));
    }
    // Catastrophic actions are refused by name, whether or not this build
    // knows a command of that name.
    // The one exception is the app's own embedded owner session on the loopback listener (see
    // `remote::EMBEDDED_LOCAL_TOOLS`); each of those tools still runs its own two-step confirmation.
    let embedded_local = crate::remote::embedded_local_allows(device, loopback, &call.name);
    if crate::remote::is_catastrophic(&call.name) && !embedded_local {
        return Err(CommandError::new(
            ErrorCode::RemoteForbidden,
            format!(
                "{} is never available to remote clients; run it on the device",
                call.name
            ),
        ));
    }
    let spec = catalog::registry().lookup(&call.name);
    // The sign-in window is on this device's screen: no paired or guest device may open it.
    let own_credential = crate::remote::is_embedded_local(device, loopback);
    if spec.is_some_and(|spec| state.service.refuses_login_window(spec, own_credential)) {
        return Err(CommandError::new(
            ErrorCode::RemoteForbidden,
            format!(
                "{} is never available to remote clients; run it on the device",
                call.name
            ),
        ));
    }
    // Guests of every kind, including party guests.
    if device.is_guest() || device.is_party_guest() {
        crate::guest_access::refuse_listening_sort(&call.arguments)?;
    }
    let mut preview_needed = false;
    let name = call.name.as_str();
    let party_reads = device.is_party_guest() && crate::party::scoped_read(name);
    // Radio lyrics must use the listening guest's named song. Even a malformed
    // radio flag must bypass routes that use the supplied id as a host lookup.
    let radio_lyrics = crate::party::PARTY_LYRICS.contains(&name)
        && call.arguments["visibleTrack"]
            .get("radio")
            .is_some_and(|flag| flag.as_bool() != Some(false));
    let party_rules = if party_reads || (device.is_party_guest() && name == "search_source") {
        let rules = state
            .service
            .party
            .read_rules(&device.id)
            .ok_or_else(party_denied)?;
        crate::party::check_library_access(&rules, true, name)?;
        if (crate::party::PARTY_PAGES.contains(&name) && !rules.catalog_pages)
            || (crate::party::PARTY_LYRICS.contains(&name) && (!rules.lyrics || radio_lyrics))
            || (name == "resolve_track_album" && call.arguments["spotifyOnly"] == true)
        {
            return Err(party_denied());
        }
        if name == "search_source" {
            crate::party::check_guest_search_source(&rules, &call.arguments)?;
            let kinds = call.arguments["kinds"]
                .as_array()
                .ok_or_else(party_denied)?;
            if kinds.is_empty()
                || kinds.iter().any(|k| {
                    k != "track" && !(rules.catalog_pages && (k == "artist" || k == "album"))
                })
            {
                return Err(party_denied());
            }
        }
        Some(rules)
    } else {
        None
    };
    // Keep the same listening session through a provider read, including a
    // revoke-and-restore while the request is queued or in flight.
    let listening = device.is_guest() && !device.is_party_guest();
    let guest_revision = listening
        .then(|| state.devices.transfer_revision(&device.id))
        .flatten();
    let guest_perms = if listening {
        state
            .devices
            .listening_guest_permissions(&device.id)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::TokenScopeDenied, "The guest session has ended")
            })?
    } else {
        party_rules.as_ref().filter(|_| party_reads).map(|rules| {
            let mut perms =
                crate::guest_access::GuestPermissions::party_preset(&rules.library_access);
            perms.beats = rules.beats;
            perms
        })
    };
    let guest_changed = || {
        guest_revision.is_none()
            || state.devices.transfer_revision(&device.id) != guest_revision
            || state
                .devices
                .listening_guest_permissions(&device.id)
                .flatten()
                != guest_perms
    };
    let public_spotify_playlist = !device.is_party_guest()
        && guest_perms.as_ref().is_some_and(|perms| {
            crate::guest_access::public_spotify_playlist_read(perms, name, &call.arguments)
        });
    let youtube_link = call.name == "resolve_youtube_link";
    if youtube_link && (device.is_party_guest() || device.is_guest() && guest_perms.is_none()) {
        return Err(party_denied());
    }
    let reservation = guest_perms
        .as_ref()
        .filter(|_| call.name == "add_tracks_to_playlist")
        .and_then(|p| state.saves.reservation(&device.id, p, &call.arguments));
    if let Some(spec) = spec {
        let verdict = match &guest_perms {
            Some(perms) => {
                if reservation.is_some() {
                    // Limited to validating this request. Never persist a view or edit grant.
                    let mut scoped = perms.with_own_playlist(
                        call.arguments["playlistId"].as_str().unwrap_or_default(),
                    );
                    scoped.library_access.get_or_insert_with(Default::default);
                    crate::guest_access::gate(&scoped, spec, &call.arguments)?;
                } else {
                    crate::guest_access::gate(perms, spec, &call.arguments)?;
                }
                // Only individual playlist occurrences passed the gate. The ordinary
                // remote deletion policy still applies to all other callers.
                if spec.name == "remove_playlist_entries" {
                    Verdict::Allow
                } else {
                    match state.policy.check(Tier::Control, spec)? {
                        Verdict::Allow => Verdict::Allow,
                        _ => {
                            eprintln!("burrata-daemon: guest tool refused: {}", spec.name);
                            return Err(CommandError::new(
                                ErrorCode::TokenScopeDenied,
                                "The host has not shared this with guests",
                            ));
                        }
                    }
                }
            }
            None if browser_rejection(local, device, &spec.name) => Verdict::Allow,
            None if embedded_local && state.policy.remote_manage => Verdict::Allow,
            None => match state.policy.check_device(device, spec) {
                // An owner's own browser session (cookie) on a daemon that allows remote management takes the
                // same two-step as an admin token: preview, then confirm. Bearer tokens and guests keep the
                // plain refusal.
                Err(error)
                    if error.code == ErrorCode::TokenScopeDenied
                        && owner_two_step(local, device, spec) =>
                {
                    Verdict::NeedsConfirmation
                }
                other => other?,
            },
        };
        // A new party can clear the native queue. Keeping the current queue
        // does not require playback control beyond the ordinary Party policy.
        if name == "party_start"
            && call.arguments["startWith"] == "empty"
            && !device.is_guest()
            && !device.is_party_guest()
            && !device.is_embedded()
            && !crate::device_access::of(device).control_here()
        {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "Starting a party with an empty queue needs the Playback switch, which is off for this device",
            ));
        }
        if device.is_guest() && spec.name == "search_tracks" {
            crate::party::check_guest_track_search(&call.arguments)?;
        }
        // Suggestions can use signed-in providers. Guests may search only the public catalog.
        if device.is_guest()
            && guest_perms.is_none()
            && spec.name == "catalog_artist_suggestions"
            && !call.arguments["provider"]
                .as_str()
                .is_some_and(crate::party::guest_suggestion_provider)
        {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "Guests cannot search that source",
            ));
        }
        // Network clients never get local paths or provenance, whatever tier.
        if spec.name == "query_tracks" {
            burrata_service::policy::check_query_tracks(Principal::ReadOnly, &call.arguments)?;
        }
        if verdict == Verdict::NeedsConfirmation {
            if dry_run {
                preview_needed = true;
            } else {
                state.confirmations.consume(
                    confirmation.as_deref(),
                    device,
                    &call.name,
                    &call.arguments,
                )?;
            }
        }
    }
    *slot = if device.is_guest() || device.is_party_guest() {
        let network = spec.is_some_and(|s| s.effects.contains(burrata_service::Effect::Network));
        Some(
            state
                .budgets
                .for_tool(&call.name)
                .acquire(&device.id, network)
                .await
                .ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::RateLimited,
                        "Guest request limit reached. Try again shortly.",
                    )
                })?,
        )
    } else {
        None
    };
    let mut lyric_track = None;
    if let Some(rules) = &party_rules {
        if crate::party::PARTY_LYRICS.contains(&name) {
            let id = call.arguments["visibleTrack"]["trackId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 2000)
                .ok_or_else(party_denied)?;
            let ctx = &state.service.ctx;
            let row = crate::off_worker(|| {
                state
                    .service
                    .party
                    .lyric_listing(ctx, rules, &device.id, id)
            })
            .ok_or_else(party_denied)?;
            lyric_track = Some(json!({
                "trackName":row["title"], "artistName":row["artist"],
                "albumName":row["album"].as_str().filter(|s| !s.trim().is_empty()),
                "durationSeconds":row["durationSeconds"].as_f64().unwrap_or_default()
            }));
        }
        if name == "get_playlist_artwork" {
            let shared = crate::party::party_shared_playlists(&state.service.ctx.store, rules);
            if call.arguments["collectionIds"]
                .as_array()
                .is_none_or(|ids| {
                    ids.iter()
                        .any(|id| !shared.iter().any(|s| id == s.as_str()))
                })
            {
                return Err(party_denied());
            }
        }
    }
    // Party reads are checked again on return by guard_read, including early returns.
    if !party_reads && guest_perms.is_some() && guest_changed() {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "Guest permissions changed",
        ));
    }
    // An exact Spotify lookup counts toward the same per-guest limit as `get_track`.
    if call.name == "get_remote_track"
        && device.is_guest()
        && !dry_run
        && !crate::stream::guest_spotify_ask(&device.id)
    {
        return Err(CommandError::new(
            ErrorCode::RateLimited,
            "Guest request limit reached. Try again shortly.",
        ));
    }
    if let Some(perms) = guest_perms
        .as_ref()
        .filter(|_| youtube_link || matches!(call.name.as_str(), "get_track" | "get_tracks"))
    {
        // Each requested track must be one this guest could stream (shared or an online result).
        let ids = if youtube_link {
            // Never resolve guest-supplied metadata against the host library.
            call.arguments["trackId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 2000)
                .map(|id| vec![id.to_owned()])
                .unwrap_or_default()
        } else {
            crate::guest_access::track_ids_of(&call.arguments)
        };
        if ids.is_empty() || ids.len() > 200 {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "The host has not shared this with guests",
            ));
        }
        // A Spotify song may have to be looked up. Each one asked for counts, cached or not, so
        // the limit tells nothing about what was asked before.
        for id in &ids {
            if crate::guest_access::may_stream_spotify(perms, id, false)
                && !crate::stream::guest_spotify_ask(&device.id)
            {
                return Err(CommandError::new(
                    ErrorCode::RateLimited,
                    "Guest request limit reached. Try again shortly.",
                ));
            }
        }
        let mut rows = Vec::new();
        for id in ids {
            if party_reads {
                let track = crate::stream::explicit_guest_stream_track(
                    &state.service.ctx,
                    perms,
                    &id,
                    false,
                )
                .await
                .map_err(|_| party_denied())?;
                rows.push(json!(track));
                continue;
            }
            let grant = crate::stream::authorize_guest_stream(
                &state.service.ctx,
                &state.devices,
                Some(device),
                &id,
                false,
                youtube_link,
            )
            .await
            .map_err(|refused| match refused {
                crate::stream::Refused::NotAllowed => {
                    CommandError::new(ErrorCode::TokenScopeDenied, "Track not shared")
                }
                crate::stream::Refused::TryAgain => CommandError::new(
                    ErrorCode::Busy,
                    "This song could not be looked up just now. Try again in a moment.",
                ),
                crate::stream::Refused::Spotify(reason) => {
                    use burrata_providers::remote_playlists::GuestSpotifyLookupFailure;
                    if reason == GuestSpotifyLookupFailure::TrackUnavailable {
                        CommandError::failed(reason.message())
                    } else {
                        CommandError::new(ErrorCode::Busy, reason.message())
                    }
                }
            })?;
            let track = grant.track.ok_or_else(|| {
                CommandError::new(ErrorCode::TokenScopeDenied, "Track not shared")
            })?;
            if youtube_link {
                if dry_run {
                    return Ok(Value::Null);
                }
                let result = crate::stream::guest_youtube_link(
                    &state.service,
                    &track,
                    grant.public_only,
                    device.id.clone(),
                )
                .await
                .map_err(|_| {
                    CommandError::new(ErrorCode::Busy, "Couldn’t reach YouTube. Try again.")
                })?;
                if guest_changed() {
                    return Err(CommandError::new(
                        ErrorCode::TokenScopeDenied,
                        "Guest permissions changed",
                    ));
                }
                return Ok(result);
            }
            rows.push(json!(track));
        }
        let mut projected = guest_track_rows(rows);
        if !party_reads && guest_changed() {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "Guest permissions changed",
            ));
        }
        return Ok(if call.name == "get_track" {
            json!({"track":projected["items"][0]})
        } else {
            projected["items"].take()
        });
    }
    let guest_artwork_provider = guest_perms
        .as_ref()
        .filter(|perms| perms.has_explicit_library_access())
        .and_then(|_| crate::guest_access::catalog_artwork_provider(&call.name));
    if let Some(provider) = guest_artwork_provider.filter(|_| !dry_run) {
        let id = call.arguments["trackId"].as_str().unwrap_or_default();
        let authorized = crate::stream::authorize_guest_stream(
            &state.service.ctx,
            &state.devices,
            Some(device),
            id,
            false,
            true,
        )
        .await;
        if !matches!(authorized.ok().and_then(crate::stream::StreamGrant::shared), Some(track) if track.provider == provider)
        {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "The host has not shared artwork for this track",
            ));
        }
    }
    if let Some(perms) = guest_perms
        .as_ref()
        .filter(|_| call.name == "create_playlist" || reservation.is_some())
    {
        if idempotency_key.is_some()
            || call.arguments.get("idempotencyKey").is_some()
            || call.arguments.get("tracks").is_some()
            || call
                .arguments
                .get("dryRun")
                .is_some_and(|v| !v.is_boolean())
        {
            return Err(playlist_write_denied());
        }
        let dry = dry_run || call.arguments["dryRun"] == true;
        return match reservation {
            Some(name) => {
                state
                    .saves
                    .finish(state, &device.id, perms, &call.arguments, name, dry)
                    .await
            }
            None => state.saves.reserve(&device.id, perms, &call.arguments, dry),
        };
    }
    let scoped_write = guest_perms.as_ref().filter(|perms| {
        (perms.has_explicit_library_access() || call.name == "remove_playlist_entries")
            && crate::guest_access::playlist_write(&call.name)
    });
    if let Some(perms) = scoped_write {
        // Cached create results can re-grant an old playlist after revocation.
        // Refuse replay keys rather than silently repeating a mutation.
        if idempotency_key.is_some() {
            return Err(playlist_write_denied());
        }
        if call.name != "create_playlist" {
            tokio::time::timeout(
                std::time::Duration::from_secs(12),
                check_guest_playlist_edit(state, device, perms, call, dry_run),
            )
            .await
            .map_err(|_| playlist_write_denied())??;
        }
        if state.devices.guest_permissions(&device.id).as_ref() != Some(perms) {
            return Err(playlist_write_denied());
        }
    }
    let scoped_guest_export = guest_perms
        .as_ref()
        .is_some_and(|perms| perms.has_explicit_library_access())
        && matches!(
            call.name.as_str(),
            "preview_portable_playlist_export" | "render_portable_playlist_export"
        );
    // A shared track keeps the lyrics stored with the host's file. Every other
    // track gets public lyrics only (the dispatch below, which drops the id).
    // Online ids are excluded: a guest can put any of them in its own host
    // playlist, which would tell it whether the host has the file.
    if let Some(perms) = guest_perms
        .as_ref()
        .filter(|_| !party_reads && call.name == "get_lyrics" && !radio_lyrics && !dry_run)
    {
        if let Some(id) = call.arguments["visibleTrack"]["trackId"]
            .as_str()
            .filter(|id| id.len() <= 2000 && !crate::guest_access::is_online_stream_id(id))
        {
            let ctx = &state.service.ctx;
            if crate::stream::guest_has_shared_listing(ctx, perms, id).await {
                if let Some(lyrics) = burrata_providers::lyrics::stored_lyrics(&ctx.store, id).await
                {
                    if guest_changed() {
                        return Err(CommandError::new(
                            ErrorCode::TokenScopeDenied,
                            "Guest permissions changed",
                        ));
                    }
                    return serde_json::to_value(lyrics)
                        .map_err(|_| CommandError::failed("Lyrics could not be read"));
                }
            }
        }
    }
    let request = |dry_run: bool| Request {
        name: call.name.clone(),
        arguments: match &guest_perms {
            Some(perms) => {
                let mut args =
                    crate::guest_access::sanitize_guest_args(perms, &call.name, &call.arguments);
                if let Some(track) = &lyric_track {
                    args["visibleTrack"] = track.clone();
                }
                args
            }
            None => {
                let mut args = call.arguments.clone();
                if call.name == "list_radio_stations" && !own_credential {
                    if let Some(args) = args.as_object_mut() {
                        args.remove("includeShareability");
                    }
                }
                args
            }
        },
        principal: match (&guest_perms, spec) {
            (Some(_), Some(spec)) if crate::guest_access::needs_full_principal(spec) => {
                Principal::Full
            }
            _ => principal_for(device, &call.name),
        },
        dry_run,
        // Replay caches are keyed per principal class, so scope the key to
        // the device: one device's key never replays another's result.
        idempotency_key: idempotency_key
            .as_ref()
            .filter(|_| {
                party_rules.is_none() && guest_artwork_provider.is_none() && !scoped_guest_export
            })
            .map(|key| format!("{}:{key}", device.id)),
    };
    // Only the shell's embedded credential on the loopback listener qualifies.
    // Ordinary owner cookies and paired tokens still use the daemon permission gate.
    let window = state.service.window_handler();
    let handler: &dyn burrata_service::Handler = if own_credential {
        &window
    } else {
        state.service.as_ref()
    };
    if preview_needed {
        let spec = spec.expect("a deletion has a spec");
        let preview = if spec.dry_run {
            Some(
                catalog::registry()
                    .dispatch(handler, &state.service.idempotency, request(true))
                    .await?,
            )
        } else {
            None
        };
        let token = state
            .confirmations
            .issue(device, &call.name, &call.arguments);
        return Ok(json!({
            "dryRun": true,
            "requiresConfirmation": true,
            "tool": call.name,
            "confirmationToken": token,
            "expiresInSeconds": crate::remote::CONFIRMATION_TTL.as_secs(),
            "preview": preview,
            "next": "repeat the call without dryRun and with this confirmationToken to delete"
        }));
    }
    let scoped_playlists = if let Some(perms) = guest_perms.as_ref().filter(|perms| {
        perms.has_explicit_library_access()
            && match call.name.as_str() {
                "list_collections"
                | "list_playlists"
                | "get_playlist"
                | "get_sidebar_layout"
                | "preview_portable_playlist_export"
                | "render_portable_playlist_export" => true,
                "list_tracks_page" | "ui_list_tracks_page" => call.arguments["view"] != "library",
                _ => false,
            }
    }) {
        use crate::guest_access::Reach;
        let access = perms.playlists_access();
        if access.mode == Reach::None {
            Some(Vec::new())
        } else {
            let selected = (access.mode == Reach::Selected).then(|| access.playlists.clone());
            let store = state.service.ctx.store.clone();
            Some(
                tokio::task::spawn_blocking(move || store.shared_playlist_ids(selected.as_deref()))
                    .await
                    .map_err(|_| CommandError::failed("Could not read shared playlists"))?
                    .map_err(|_| CommandError::failed("Could not read shared playlists"))?,
            )
        }
    } else {
        None
    };
    // The party tools learn who is asking from the device, never from the
    // arguments.
    let caller = burrata_service::device_sync::Caller {
        device_id: device.id.clone(),
        name: device.name.clone(),
        // Owner tier: a manage or admin token that is not a guest session.
        owner: (device.tier >= Tier::Manage || device.sync_allowed) && !device.is_guest(),
        local: local && !device.is_guest(),
        connections_only: device.connections_only_sync(),
    };
    let owner = caller.owner;
    let dispatch = burrata_service::device_sync::CALLER.scope(
        caller,
        crate::party::CALLER.scope(
            device.clone(),
            catalog::registry().dispatch(handler, &state.service.idempotency, request(dry_run)),
        ),
    );
    // Boxed: the two branches would otherwise each hold the whole dispatch future.
    let dispatch = Box::pin(dispatch);
    let dispatch = async {
        if owner {
            dispatch.await
        } else {
            burrata_store::storage::NOT_OWNER.scope((), dispatch).await
        }
    };
    let guest_view = match &guest_perms {
        Some(perms) => Some(guest_playlist_view(state, perms, call).await?),
        None => None,
    };
    // A party guest without the shared library reads catalog rows as listening
    // guests do: nothing is filled in from what the host has.
    let party_public = device.is_party_guest()
        && (party_rules.is_some()
            || !crate::party::current_settings(&state.service.ctx)
                .library_access
                .saved_library);
    let dispatch = async {
        if let Some(view) = guest_view {
            burrata_service::handlers::GUEST_CATALOG
                .scope(
                    (),
                    burrata_service::handlers::GUEST_PLAYLIST_ROWS.scope(view, dispatch),
                )
                .await
        } else if party_public {
            burrata_service::handlers::GUEST_CATALOG
                .scope((), dispatch)
                .await
        } else {
            dispatch.await
        }
    };
    // A guest's library lists are built from its grant alone, inside the handlers.
    let guest_scope = guest_perms
        .as_ref()
        .and_then(|perms| perms.library_access.as_ref())
        .map(|access| burrata_store::storage::GuestScope {
            saved: access.saved_library,
            jellyfin: access.jellyfin,
            subsonic: access.subsonic,
        });
    let dispatch = async {
        match guest_scope {
            Some(scope) => {
                burrata_service::handlers::GUEST_SCOPE
                    .scope(scope, dispatch)
                    .await
            }
            None => dispatch.await,
        }
    };
    // Only public catalog operations receive a live credential grant.
    let guest_caller = if device.is_guest() || device.is_party_guest() {
        let mut scope = burrata_store::storage::GuestSearchScope {
            listening_guest: !device.is_party_guest(),
            device_id: device.id.clone(),
            issued: state.devices.issued(&device.id).unwrap_or_default(),
            public_spotify_playlist: public_spotify_playlist
                || (name == "search_source"
                    && !device.is_party_guest()
                    && guest_perms
                        .as_ref()
                        .is_some_and(|p| p.spotify == crate::guest_access::SpotifyAccess::Search)),
            ..Default::default()
        };
        if let Some(p) = guest_perms.as_ref() {
            scope.radio_all = p.radio_stations.mode == crate::guest_access::Reach::All;
            if p.radio_stations.mode == crate::guest_access::Reach::Selected {
                scope.radio_ids = p.radio_stations.stations.clone();
            }
        }
        if listening
            && name == "search_radio_stations"
            && call.arguments["browse"] == true
            && guest_perms.as_ref().is_some_and(|p| p.search_online)
        {
            let devices = state.devices.clone();
            let id = device.id.clone();
            scope.radio_directory_access = Some(Arc::new(move || {
                guest_revision.is_some() && devices.transfer_revision(&id) == guest_revision
            }));
        }
        let removal = call.name == "remove_playlist_entries";
        if !device.is_party_guest()
            && (removal
                || (crate::guest_access::connected_catalog(&call.name)
                    && guest_perms.as_ref().is_some_and(|p| p.connected_services)))
        {
            let devices = state.devices.clone();
            let id = device.id.clone();
            let revision = guest_revision;
            if guest_changed() {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "The host has not shared this with guests",
                ));
            }
            let live =
                Arc::new(move || revision.is_some() && devices.transfer_revision(&id) == revision);
            if removal {
                scope.removal_access = Some(live);
                scope.removal_token = call.arguments["undoToken"].as_str().map(str::to_owned);
                let devices = state.devices.clone();
                let id = device.id.clone();
                let expected = guest_perms.clone().ok_or_else(playlist_write_denied)?;
                scope.removal_commit = Some(Arc::new(move |tx| {
                    let _guard = devices
                        .guest_commit_guard(&id, &expected)
                        .ok_or("The host has not shared this with guests")?;
                    tx.commit().map_err(|error| error.to_string())
                }));
            } else {
                scope.catalog_access = Some(live);
            }
        }
        if let Some(settings) = party_rules.as_ref().filter(|_| name == "search_source") {
            let ctx = &state.service.ctx;
            scope.saved = settings.library_access.saved_library;
            scope.playlists = crate::party::party_shared_playlists(&ctx.store, settings);
        }
        Some(scope)
    } else {
        None
    };
    let dispatch = async {
        match guest_caller {
            Some(guest) => {
                burrata_store::storage::GUEST_CALLER
                    .scope(guest, dispatch)
                    .await
            }
            None => dispatch.await,
        }
    };
    // A guest's server downloads: shared or public songs only, a few at a time.
    let (_downloads, download_rows) = match &guest_perms {
        Some(perms) if call.name == "download_on_server" => {
            let (gate, rows) = check_guest_download(state, device, perms, &call.arguments).await?;
            (Some(gate), Some(rows))
        }
        _ => (None, None),
    };
    let dispatch = async {
        match download_rows {
            Some(rows) => {
                burrata_service::handlers::GUEST_DOWNLOAD_ROWS
                    .scope(rows, dispatch)
                    .await
            }
            None => dispatch.await,
        }
    };
    let protected_read = listening
        && guest_perms.is_some()
        && (radio_lyrics
            || guest_artwork_provider.is_some()
            || crate::guest_access::ACCOUNT_PLAYLIST_TOOLS.contains(&name)
            || crate::guest_access::CATALOG_MORE_TOOLS.contains(&name)
            || crate::guest_access::connected_catalog(name)
            || crate::guest_access::public_music_metadata(name)
            || matches!(
                name,
                "list_search_sources" | "list_radio_stations" | "resolve_radio_station_artwork"
            ));
    // Preserve network charges for dispatched reads even if a change of
    // permission means we must withhold the provider's response.
    if protected_read && spec.is_some_and(|s| s.effects.contains(burrata_service::Effect::Network))
    {
        if let Some(slot) = slot.as_mut() {
            slot.keep_charge();
        }
    }
    let result = if guest_artwork_provider.is_some() {
        let result = tokio::time::timeout(std::time::Duration::from_secs(8), dispatch)
            .await
            .map_err(|_| CommandError::failed("The shared track artwork could not be loaded"))?
            .map_err(|_| CommandError::failed("The shared track artwork could not be loaded"))?;
        if state.devices.guest_permissions(&device.id).as_ref() != guest_perms.as_ref() {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "The host has not shared artwork for this track",
            ));
        }
        Ok(result)
    } else if let Some(ids) = scoped_playlists {
        burrata_service::handlers::VISIBLE_SHARED_PLAYLIST_IDS
            .scope(ids, dispatch)
            .await
    } else {
        dispatch.await
    };
    if protected_read && guest_changed() {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "The host has not shared this with guests",
        ));
    }
    let result = if device.is_party_guest() && call.name == "search_source" {
        party_search_result(result)
    } else {
        result
    };
    let mut result = result.map_err(|error| {
        if guest_perms.is_some()
            && crate::guest_access::catalog_browse_provider(&call.name).is_some()
        {
            CommandError::failed("The shared library could not be loaded")
        } else {
            error
        }
    })?;
    if call.name == "get_my_permissions" {
        result["partyAvailable"] = json!(state.service.ctx.playback.is_some());
        if device.is_guest() && !device.is_party_guest() {
            result["partyMember"] = json!(state.service.party.guest_name(&device.id).is_some());
        }
    }
    if call.name == "get_capabilities" {
        narrow_capabilities(state, device, local, loopback, &mut result);
    }
    if let (Some(perms), Some(search)) = (
        guest_perms.as_ref(),
        catalog::registry().lookup("search_source"),
    ) {
        crate::guest_access::project_guest_sources(perms, search, &call.name, &mut result);
    }
    if public_spotify_playlist && name == "search_remote_playlists" {
        remove_keys(
            &mut result,
            &[
                "imported",
                "bindingId",
                "collectionId",
                "canEdit",
                "writeCapabilities",
            ],
        );
    }
    if device.is_guest() && call.name == "catalog_artist_suggestions" {
        if let Some(rows) = result.as_array_mut() {
            for row in rows {
                // Keep the wire shape without exposing cached cross-provider identities.
                row["verifiedLinks"] = json!([]);
            }
        }
    }
    if device.is_guest() && call.name == "get_settings" {
        crate::remote::guest_settings(&mut result);
    }
    if guest_perms
        .as_ref()
        .is_some_and(|perms| perms.has_explicit_library_access())
    {
        project_scoped_guest_library_response(&call.name, &mut result);
    }
    if device.is_guest() {
        project_guest_page_fields(&call.name, &mut result);
    }
    if device.is_guest()
        && matches!(
            call.name.as_str(),
            "move_playlist_entry" | "remove_playlist_entries"
        )
    {
        remove_keys(&mut result, &["trackId"]);
    }
    if guest_perms.is_some() && call.name == "download_on_server" {
        project_guest_download(&device.id, &mut result);
    }
    if device.is_guest() {
        strip_host_track_state(&mut result);
        if !crate::guest_access::lists_public_rows(&call.name) {
            burrata_service::tracks::blank_song_addresses(&mut result);
        }
        if matches!(
            call.name.as_str(),
            "playback_state" | "get_playback_snapshot" | "queue_tracks" | "play_tracks_queued"
        ) {
            burrata_service::tracks::clear_provenance(&mut result);
        }
    }
    if device.is_party_guest() && name == "search_source" {
        state.service.party.remember_search(&device.id, &result);
    }
    if !state
        .devices
        .lookup(&device.id)
        .is_some_and(|device| state.may_view_linked_album_source(&device, loopback))
    {
        project_limited_album_reply(name, &mut result)?;
    }
    Ok(result)
}

fn project_limited_album_reply(name: &str, result: &mut Value) -> Result<(), CommandError> {
    // These commands return the link itself (including used, linked or a
    // review token). Withhold the whole answer on a management downgrade.
    if matches!(name, "find_album_sources" | "set_album_source") {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "Album source access changed",
        ));
    }
    // A browser can still refuse its unverified upload. An explicit null
    // prevents a fallback to the last album ID remembered by an older page.
    if name == "reject_ai_match" && result.get("albumSourceId").is_some() {
        result["albumSourceId"] = Value::Null;
    }
    burrata_service::tracks::strip_linked_album_source(result);
    Ok(())
}

// A provider can fail the call or return partial results with a warning.
fn party_search_result(mut result: Result<Value, CommandError>) -> Result<Value, CommandError> {
    fn clean(message: &mut String) {
        if message.to_ascii_lowercase().contains("yt-dlp") {
            // Raw stderr can contain URLs and local paths.
            use burrata_core::playback_failure::{
                extractor_diagnostic_reason, safe_extractor_error,
            };
            eprintln!(
                "burrata-daemon: party search yt-dlp: {} ({})",
                safe_extractor_error(message),
                extractor_diagnostic_reason(message)
            );
            *message = "Could not search this source".into();
        }
    }
    match &mut result {
        Err(error) => clean(&mut error.message),
        Ok(page) => {
            if let Some(Value::String(progress)) = page.get_mut("progress") {
                clean(progress);
            }
            if let Some(warnings) = page.get_mut("warnings").and_then(Value::as_array_mut) {
                for warning in warnings {
                    if let Value::String(message) = warning {
                        clean(message);
                    }
                }
            }
        }
    }
    result
}

const GUEST_DOWNLOAD_TRACKS: usize = 100;
const GUEST_DOWNLOADS_RUNNING: usize = 2;
/// Unfinished guest downloads in all, however many guests or rejoins there are.
const GUEST_DOWNLOADS_TOTAL: usize = 10;
/// The unfinished operations each guest started.
static GUEST_DOWNLOADS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
> = std::sync::LazyLock::new(Default::default);
/// One guest download is checked and started at a time, so the count cannot be raced past.
static GUEST_DOWNLOAD_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn check_guest_download(
    state: &RemoteState,
    device: &Device,
    perms: &crate::guest_access::GuestPermissions,
    args: &Value,
) -> Result<
    (
        tokio::sync::MutexGuard<'static, ()>,
        Vec<burrata_core::models::Track>,
    ),
    CommandError,
> {
    // Rows would be downloaded in place of the ids checked below: a guest names songs by id only.
    if ["tracks", "pickCandidateId", "playlistId"]
        .iter()
        .any(|key| args.get(key).is_some_and(|value| !value.is_null()))
    {
        return Err(CommandError::invalid_argument(
            "Guests download songs by their id",
        ));
    }
    let ids: Vec<&str> = args["trackIds"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(Some(&args["trackId"]))
        .filter_map(Value::as_str)
        .collect();
    if ids.len() > GUEST_DOWNLOAD_TRACKS {
        return Err(CommandError::invalid_argument(format!(
            "Guests can download up to {GUEST_DOWNLOAD_TRACKS} songs at a time"
        )));
    }
    let ctx = &state.service.ctx;
    let mut rows = Vec::with_capacity(ids.len());
    for id in ids {
        let row = match crate::stream::guest_shared_listing(ctx, perms, id).await {
            Some(shared) => Some(shared),
            None => {
                let (store, key) = (ctx.store.clone(), id.to_owned());
                tokio::task::spawn_blocking(move || store.public_catalog_track(&key))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            }
        };
        // A private id answers exactly like an unknown one.
        rows.push(row.ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "That track is not available")
        })?);
    }
    let gate = GUEST_DOWNLOAD_GATE.lock().await;
    let (own, total) = GUEST_DOWNLOADS.lock().map_or((0, 0), |mut map| {
        // Waiting for a source is unfinished too; finished and cancelled ones are forgotten.
        map.retain(|_, started| {
            started.retain(|id| ctx.downloads.is_unfinished(ctx, id));
            !started.is_empty()
        });
        (
            map.get(&device.id).map_or(0, Vec::len),
            map.values().map(Vec::len).sum::<usize>(),
        )
    });
    if own >= GUEST_DOWNLOADS_RUNNING || total >= GUEST_DOWNLOADS_TOTAL {
        return Err(CommandError::new(
            ErrorCode::Busy,
            "Wait for your earlier downloads to finish",
        ));
    }
    Ok((gate, rows))
}

/// A started download answers with its id, state and counts only. A plan names the host's folder,
/// sources and own titles, so a guest only learns that the request would be accepted.
fn project_guest_download(device: &str, result: &mut Value) {
    let Some(id) = result["operationId"].as_str().map(str::to_owned) else {
        *result = json!({"dryRun": true});
        return;
    };
    if let Ok(mut map) = GUEST_DOWNLOADS.lock() {
        let started = map.entry(device.to_owned()).or_default();
        if !started.contains(&id) {
            started.push(id);
        }
    }
    if let Some(object) = result.as_object_mut() {
        object
            .retain(|key, _| matches!(key.as_str(), "operationId" | "state" | "counts" | "reused"));
    }
}

fn remove_keys(value: &mut Value, keys: &[&str]) {
    match value {
        Value::Object(object) => {
            object.retain(|key, _| !keys.contains(&key.as_str()));
            object.values_mut().for_each(|v| remove_keys(v, keys));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| remove_keys(v, keys)),
        _ => {}
    }
}

/// Whatever a tool returned: no guest reply says where the host keeps a song, whether the host has
/// it, or what the host thinks of it.
/// Top-level fields of a guest's track page. What else the host's page reports (which sorts
/// have data, for one) describes the host's library.
fn project_guest_page_fields(tool: &str, result: &mut Value) {
    if !matches!(tool, "list_tracks_page" | "ui_list_tracks_page") {
        return;
    }
    if let Some(page) = result.as_object_mut() {
        page.retain(|key, _| {
            matches!(
                key.as_str(),
                "items" | "tracks" | "total" | "offset" | "limit" | "hasMore" | "sortPending"
            )
        });
        if tool == "ui_list_tracks_page" {
            page.insert("sortAvailability".into(), Value::Null);
            page.insert("sortAvailabilityPending".into(), json!(false));
        }
    }
}

fn project_scoped_guest_library_response(tool: &str, result: &mut Value) {
    fn public_playlist(row: &mut Value) {
        if let Some(object) = row.as_object_mut() {
            object.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "id" | "name" | "trackCount" | "canUndoGuestRemoval"
                )
            });
        }
    }

    let rows = match tool {
        "list_collections" => result.as_array_mut(),
        "list_playlists" => {
            if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
                for item in items {
                    if let Some(mut playlist) = item.get_mut("playlist").map(Value::take) {
                        public_playlist(&mut playlist);
                        *item = json!({ "playlist": playlist });
                    }
                }
            }
            return;
        }
        "list_tracks_page" => result.get_mut("items").and_then(Value::as_array_mut),
        "get_playlist" => {
            if let Some(page) = result.as_object_mut() {
                page.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "playlist" | "tracks" | "offset" | "limit" | "total" | "hasMore"
                    )
                });
                if let Some(playlist) = page.get_mut("playlist") {
                    public_playlist(playlist);
                }
            }
            result.get_mut("tracks").and_then(Value::as_array_mut)
        }
        "ui_list_tracks_page"
        | "list_library_entity_tracks"
        | "browse_jellyfin"
        | "browse_subsonic" => result.get_mut("tracks").and_then(Value::as_array_mut),
        _ => return,
    };
    for row in rows.into_iter().flatten() {
        if tool == "list_collections" {
            public_playlist(row);
        } else if let Some(track) = row.as_object_mut() {
            // Covers in the host's files and on its media server have a route of their own.
            let cover = track
                .get("artworkUrl")
                .and_then(Value::as_str)
                .and_then(burrata_core::public_url::catalog_art);
            track.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "id" | "provider"
                        | "providerId"
                        | "title"
                        | "artist"
                        | "album"
                        | "albumArtist"
                        | "durationSeconds"
                        | "version"
                        | "trackNumber"
                        | "discNumber"
                        | "genre"
                        | "releaseDate"
                        | "rank"
                )
            });
            track.insert("sourceUrl".into(), json!(""));
            track.insert("favorite".into(), json!(false));
            track.insert("provenance".into(), json!({}));
            if let Some(cover) = cover {
                track.insert("artworkUrl".into(), json!(cover));
            }
        }
    }
}

/// A deletion an owner's own browser session may take through the preview-and-confirm two-step.
fn owner_two_step(local: bool, device: &Device, spec: &burrata_service::CommandSpec) -> bool {
    local
        && device.tier >= Tier::Manage
        && !device.is_guest()
        && crate::remote::classify(spec) == crate::remote::Class::Deletion
}

fn narrow_capabilities(
    state: &RemoteState,
    device: &Device,
    local: bool,
    loopback: bool,
    result: &mut Value,
) {
    if let Some(tools) = result["tools"].as_array_mut() {
        let embedded = crate::remote::is_embedded_local(device, loopback);
        tools.retain(|tool| {
            tool["name"]
                .as_str()
                .and_then(|name| catalog::registry().lookup(name))
                .is_some_and(|spec| {
                    state.service.lists(spec, embedded)
                        && (state.policy.visible_to(device, spec)
                            || browser_rejection(local, device, &spec.name)
                            || (state.policy.remote_manage
                                && crate::remote::embedded_local_allows(
                                    device, loopback, &spec.name,
                                ))
                            || (state.policy.remote_manage && owner_two_step(local, device, spec)))
                })
        });
    }
    result["partyAvailable"] = json!(state.service.ctx.playback.is_some());
    result["credentialScope"] = json!(device.tier.as_str());
    result["guest"] = json!(device.is_guest());
    result["remote"] = json!(true);
    result["remoteManage"] = json!(state.policy.remote_manage);
}

async fn call_tool(
    State(state): State<RemoteState>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    // The TLS and guest listeners: never the embedded owner's loopback.
    call_response(&state, &headers, call, false).await
}

/// One `/v1/call`: also used by the loopback listener for cookie sessions. `loopback` is true only for the
/// daemon's own loopback listener (never the TLS, party or LAN-guest listeners).
pub async fn call_response(
    state: &RemoteState,
    headers: &HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
    loopback: bool,
) -> (StatusCode, Json<Value>) {
    if state.closed_session(headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(envelope::command_error_response(
                &CommandError::new(ErrorCode::GuestSharingClosed, "Guest sharing is closed"),
                None,
            )),
        );
    }
    let Some(device) = call_device(state, headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(envelope::unauthorized_call_body()),
        );
    };
    // A cookie is ambient: a cross-site form could send it. The custom header
    // cannot be set by a plain form, and SameSite=Strict covers the rest.
    if bearer(headers).is_none() && !crate::web::same_origin_strict(headers, None) {
        return (
            StatusCode::FORBIDDEN,
            Json(envelope::command_error_response(
                &CommandError::new(
                    ErrorCode::RemoteForbidden,
                    "browser sessions must come from this server's own origin",
                ),
                None,
            )),
        );
    }
    if bearer(headers).is_none() && !crate::web::csrf_header_present(headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(envelope::command_error_response(
                &CommandError::new(
                    ErrorCode::RemoteForbidden,
                    "browser sessions must send the X-Burrata-Request: 1 header",
                ),
                None,
            )),
        );
    }
    let state = state.clone();
    let call = match call {
        Ok(Json(call)) => call,
        Err(rejection) => {
            let error = CommandError::invalid_argument(rejection.body_text());
            state
                .service
                .remote_audit
                .record(&device, "?", false, error.code.as_str(), true);
            return (
                rejection.status(),
                Json(envelope::command_error_response(&error, None)),
            );
        }
    };
    let name = call.name.clone();
    let (dry_run, key) = match call.options() {
        Ok(options) => options,
        Err(error) => {
            state
                .service
                .remote_audit
                .record(&device, &name, false, error.code.as_str(), true);
            return (
                StatusCode::OK,
                Json(envelope::command_error_response(&error, Some(&name))),
            );
        }
    };
    // The device's own browser session (cookie) or an admin token minted on the
    // device is a person at that device; a bearer manage token is a remote client.
    let local = bearer(headers).is_none() || device.tier >= Tier::Admin;
    let mut slot = None;
    let wait = name == "device_sync_peer" && call.arguments["op"] == "wait";
    if wait
        && (!call.confirmation_token.is_null()
            || key.is_some()
            || dry_run
            || call.arguments.as_object().map(|a| a.len()) != Some(3)
            || ["seen", "from"]
                .iter()
                .any(|k| call.arguments[*k].as_str().is_none_or(|v| v.len() > 128)))
    {
        return (
            StatusCode::OK,
            Json(envelope::command_error_response(
                &CommandError::invalid_argument("Invalid sync wait."),
                Some(&name),
            )),
        );
    }
    let outcome = gated_call(
        &mut slot,
        &state,
        &device,
        &call,
        dry_run,
        key,
        local,
        loopback && !state.lan_guests,
    );
    let outcome = async {
        if device.is_party_guest() && (crate::party::scoped_read(&name) || name == "search_source")
        {
            return state.service.party.guard_read(&device.id, outcome).await;
        }
        outcome.await
    };
    let outcome = if let Some(mut shutdown) = state.shutdown.clone().filter(|_| wait) {
        tokio::select! {
            biased;
            _=shutdown.wait_for(|stop|*stop)=>Err(CommandError::new(ErrorCode::RemoteForbidden,"Sync server stopped.")),
            reply=outcome=>reply,
        }
    } else {
        outcome.await
    };
    if outcome.as_ref().is_err_and(|e| {
        matches!(
            e.code,
            ErrorCode::TokenScopeDenied | ErrorCode::RemoteForbidden
        )
    }) {
        if let Some(slot) = slot.take() {
            state.budgets.for_tool(&name).refund(&device.id, slot);
        }
    }
    let (code, durable) = match &outcome {
        Ok(value) if value["requiresConfirmation"] == json!(true) => ("CONFIRMATION_ISSUED", true),
        Ok(_) => (
            "OK",
            // Reads stay in the ring; anything that can change state is also
            // written to the durable log.
            catalog::registry()
                .lookup(&name)
                .is_none_or(|spec| spec.scope != burrata_service::Scope::Read),
        ),
        Err(error) => (error.code.as_str(), true),
    };
    state
        .service
        .remote_audit
        .record(&device, &name, dry_run, code, durable);
    let response = match outcome {
        Ok(result) => envelope::success_response(result),
        Err(error) => envelope::command_error_response(&error, Some(&name)),
    };
    (StatusCode::OK, Json(response))
}

#[cfg(test)]
mod tests {
    #[test]
    fn limited_album_replies_withhold_preview_and_refusal_ids() {
        for name in ["find_album_sources", "set_album_source"] {
            let mut reply =
                json!({"linked":{"id":"playlist"}, "used":"playlist", "reviewId":"review"});
            assert_eq!(
                project_limited_album_reply(name, &mut reply)
                    .unwrap_err()
                    .code,
                ErrorCode::TokenScopeDenied
            );
        }
        let mut reply = json!({"rejected":true,"candidateId":"video","albumSourceId":"playlist"});
        project_limited_album_reply("reject_ai_match", &mut reply).unwrap();
        assert_eq!(
            reply,
            json!({"rejected":true,"candidateId":"video","albumSourceId":null})
        );
        let mut reply =
            json!({"albumSongSource": {"linked":true, "id":"playlist"}, "title":"song"});
        project_limited_album_reply("playback_state", &mut reply).unwrap();
        assert_eq!(reply, json!({"title":"song"}));
    }

    #[test]
    fn party_search_hides_extractor_output_even_with_partial_results() {
        let raw = "yt-dlp failed (exit 1): ERROR: [youtube] details";
        let page = super::party_search_result(Ok(serde_json::json!({
            "results":[{"title":"Tin"}], "warnings":[raw], "complete":false
        })))
        .unwrap();
        assert_eq!(page["warnings"][0], "Could not search this source");
        assert_eq!(page["results"][0]["title"], "Tin");
        let error = super::party_search_result(Err(super::CommandError::failed(raw))).unwrap_err();
        assert_eq!(error.message, "Could not search this source");
    }

    #[test]
    fn a_local_song_reaches_a_guest_without_its_path_or_its_origin() {
        let mut reply = serde_json::json!({"queue":[{
            "id":"local:hash","provider":"local","providerId":"/music/private/a.flac",
            "provenance":{"acquisition":{"source":{"username":"peer","filename":"a.flac"}},
                          "unverifiedPlaylistPath":"../private/a.flac"}
        },{"id":"youtube:abcdefghijk","provider":"youtube","providerId":"abcdefghijk"}]});
        super::strip_host_track_state(&mut reply);
        assert_eq!(reply["queue"][0]["providerId"], "");
        assert_eq!(reply["queue"][0]["provenance"], serde_json::json!({}));
        assert_eq!(reply["queue"][1]["providerId"], "abcdefghijk");
    }

    #[test]
    fn no_guest_reply_carries_what_the_host_has_or_thinks_of_a_song() {
        let mut reply = serde_json::json!({"accountId":"host","pages":[{"results":[{"track":{
            "id":"youtube:abcdefghijk","title":"Song","localPath":"/music/a.flac","assetId":"a1",
            "favorite":true,"disposition":"accepted","dateAdded":"2026-01-01","localAvailability":"owned"
        }}]}]});
        super::strip_host_track_state(&mut reply);
        let track = &reply["pages"][0]["results"][0]["track"];
        assert_eq!(track["title"], "Song");
        assert!(track.get("localPath").is_none());
        assert!(reply.get("accountId").is_none());
        assert_eq!(track["favorite"], false);
        assert_eq!(track["localAvailability"], "none");
        for key in ["assetId", "disposition", "dateAdded"] {
            assert!(track[key].is_null(), "{key}");
        }
        let mut imported = serde_json::json!({"tracks":[
            {"sourceUrl":"https://a.test/x?key=s","provenance":{"playlistEntry":"https://a.test/x?key=s"}},
            {"sourceUrl":"https://me:pw@a.test/x"},
            {"sourceUrl":"https://www.youtube.com/@name"}
        ]});
        super::strip_host_track_state(&mut imported);
        let rows = &imported["tracks"];
        assert_eq!(rows[0]["sourceUrl"], "");
        assert!(rows[0]["provenance"].get("playlistEntry").is_none());
        assert_eq!(rows[1]["sourceUrl"], "");
        assert_eq!(rows[2]["sourceUrl"], "https://www.youtube.com/@name");
    }

    #[test]
    fn scoped_guest_playlist_and_track_responses_expose_display_fields_only() {
        let mut playlists = serde_json::json!({"items":[{
            "playlist":{"id":"shared","name":"Shared","trackCount":2,"ownerName":"Private"},
            "sourceUrl":"private","latestSnapshotId":"private"
        }],"total":1});
        super::project_scoped_guest_library_response("list_playlists", &mut playlists);
        assert_eq!(
            playlists,
            serde_json::json!({"items":[{
            "playlist":{"id":"shared","name":"Shared","trackCount":2}
        }],"total":1})
        );
        let mut tracks = serde_json::json!({"tracks":[{
            "id":"member","title":"Member","sourceUrl":"private",
            "localPath":"private","provenance":{"serverCoverArtId":"private"}
        }],"total":1});
        super::project_scoped_guest_library_response("ui_list_tracks_page", &mut tracks);
        assert_eq!(
            tracks,
            serde_json::json!({"tracks":[{
            "id":"member","title":"Member","sourceUrl":"","favorite":false,"provenance":{}
        }],"total":1})
        );
        let mut covers = serde_json::json!({"tracks":[
            {"id":"a","artworkUrl":"https://yt3.googleusercontent.com/abc=w120"},
            {"id":"b","artworkUrl":"https://music.host.example/cover/b"},
            {"id":"c","artworkUrl":"file:///music/cover.jpg"}
        ]});
        super::project_scoped_guest_library_response("get_playlist", &mut covers);
        assert_eq!(
            covers["tracks"][0]["artworkUrl"],
            "https://yt3.googleusercontent.com/abc=w120"
        );
        assert!(covers["tracks"][1].get("artworkUrl").is_none());
        assert!(covers["tracks"][2].get("artworkUrl").is_none());
    }
    use super::*;
    use std::time::Duration;

    type RadioFixture = (
        burrata_providers::lyrics::ApiRecord,
        Option<(Arc<TokenStore>, crate::guest_access::GuestPermissions)>,
    );
    tokio::task_local! {
        static RADIO_FIXTURE: RadioFixture;
    }

    #[derive(Clone)]
    struct CatalogReadFixture {
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        reply: Value,
    }

    tokio::task_local! {
        static CATALOG_READ_FIXTURE: CatalogReadFixture;
    }

    async fn complete_offline_catalog_read(
        remote: &RemoteState,
        token: &str,
        name: &str,
        arguments: Value,
        reply: Value,
        on_start: impl FnOnce(),
    ) -> Value {
        static FIXTURE: burrata_service::handlers::TaskContext =
            burrata_service::handlers::TaskContext {
                capture: || {
                    CATALOG_READ_FIXTURE
                        .try_with(|fixture| {
                            Box::new(fixture.clone()) as Box<dyn std::any::Any + Send>
                        })
                        .ok()
                },
                wrap: |value, work| {
                    let fixture = *value.downcast::<CatalogReadFixture>().unwrap();
                    // The real provider future is never polled in this offline test.
                    drop(work);
                    Box::pin(async move {
                        fixture.started.notify_one();
                        fixture.release.notified().await;
                        Ok(fixture.reply)
                    })
                },
            };
        burrata_service::handlers::register_task_context(&FIXTURE);
        let headers = HeaderMap::from_iter([(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        )]);
        let call = ToolCall {
            name: name.into(),
            arguments,
            dry_run: Value::Null,
            idempotency_key: Value::Null,
            confirmation_token: Value::Null,
        };
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let response = CATALOG_READ_FIXTURE.scope(
            CatalogReadFixture {
                started: started.clone(),
                release: release.clone(),
                reply,
            },
            call_response(remote, &headers, Ok(Json(call)), false),
        );
        let ((status, Json(body)), ()) = tokio::join!(response, async {
            tokio::time::timeout(Duration::from_secs(5), started.notified())
                .await
                .expect("the read reached the provider boundary");
            on_start();
            release.notify_one();
        });
        assert_eq!(status, StatusCode::OK);
        body
    }

    #[tokio::test]
    async fn guest_radio_search_withholds_in_flight_results_after_permission_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let host = crate::start(config).await.unwrap();
        let remote = RemoteState::new(
            host.service.clone(),
            host.devices.clone(),
            RemotePolicy {
                remote_manage: false,
            },
            host.web.signer(),
        );
        let allowed = crate::guest_access::GuestPermissions {
            search_online: true,
            ..Default::default()
        };
        let withdrawn = crate::guest_access::GuestPermissions {
            search_online: false,
            ..allowed.clone()
        };

        for (label, browse, update, restore) in [
            ("unchanged", false, false, false),
            ("withdrawn", false, true, false),
            ("restored", false, true, true),
            ("browse-unchanged", true, false, false),
            ("browse-withdrawn", true, true, false),
            ("browse-restored", true, true, true),
        ] {
            let (info, token) = host
                .devices
                .create_guest(
                    &format!("guest-radio-search-{label}"),
                    Tier::Read,
                    None,
                    Some(allowed.clone()),
                )
                .unwrap();
            let body = complete_offline_catalog_read(
                &remote,
                &token,
                "search_radio_stations",
                if browse {
                    json!({"query":"","browse":true})
                } else {
                    json!({"country":"CA","limit":20})
                },
                json!({"stations":[{
                    "id":"rb:550e8400-e29b-41d4-a716-446655440000",
                    "name":"Synthetic directory station"
                }],"count":1}),
                || {
                    if update {
                        host.devices
                            .set_guest_permissions(&info.id, withdrawn.clone())
                            .unwrap();
                    }
                    if restore {
                        host.devices
                            .set_guest_permissions(&info.id, allowed.clone())
                            .unwrap();
                    }
                },
            )
            .await;
            if update {
                assert_eq!(
                    body["structuredContent"]["error"]["code"],
                    ErrorCode::TokenScopeDenied.as_str()
                );
                assert!(!body.to_string().contains("Synthetic directory station"));
            } else {
                assert_eq!(
                    body["structuredContent"]["result"]["stations"][0]["name"],
                    "Synthetic directory station"
                );
            }

            // The rejected response must not refund an already-dispatched network search.
            let budget = remote.budgets.for_tool("search_radio_stations");
            let now = std::time::Instant::now();
            for _ in 0..19 {
                assert!(budget.admit(&info.id, true, now).is_some());
            }
            assert!(budget.admit(&info.id, true, now).is_none());
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn guest_public_catalog_reads_recheck_permissions_without_affecting_owner_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let host = crate::start(config).await.unwrap();
        let remote = RemoteState::new(
            host.service.clone(),
            host.devices.clone(),
            RemotePolicy {
                remote_manage: false,
            },
            host.web.signer(),
        );
        let allowed = crate::guest_access::GuestPermissions {
            search_online: true,
            ..Default::default()
        };
        let withdrawn = crate::guest_access::GuestPermissions::default();
        let (guest, token) = host
            .devices
            .create_guest(
                "guest-catalog-completion",
                Tier::Read,
                None,
                Some(allowed.clone()),
            )
            .unwrap();
        let (_, owner_token) = host.devices.create("Paired owner", Tier::Manage).unwrap();
        let channel_id = "UC1234567890123456789012";
        // A version-1 channel cursor with offset 20 and page size 20.
        let cursor = "eyJ2ZXJzaW9uIjoxLCJjaGFubmVsX2lkIjoiVUMxMjM0NTY3ODkwMTIzNDU2Nzg5MDEyIiwib2Zmc2V0IjoyMCwibGltaXQiOjIwfQ";
        let seed = burrata_core::models::Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Fixture song".into(),
            ..Default::default()
        };

        for (name, args, reply) in [
            (
                "browse_youtube_channel_videos",
                json!({"ownerId":channel_id,"cursor":cursor,"limit":20}),
                json!({"channelId":channel_id,"title":"Synthetic catalog result",
                    "url":format!("https://www.youtube.com/channel/{channel_id}/videos"),
                    "tracks":[],"nextCursor":null,"complete":true,"warnings":[]}),
            ),
            (
                "load_youtube_video_description",
                json!({"videoId":"abcdefghijk"}),
                json!({"description":"Synthetic catalog result"}),
            ),
            (
                "resolve_youtube_display_artist",
                json!({"videoId":"abcdefghijk","title":"Artist - Song"}),
                json!({"artist":"Synthetic catalog result"}),
            ),
            (
                "resolve_bandcamp_artist_alias",
                json!({"url":"https://synthetic.bandcamp.com"}),
                json!({"name":"Synthetic catalog result"}),
            ),
            (
                "get_song_radio",
                json!({"candidate":seed,"track":{"title":"Fixture song","artist":"Fixture artist"}}),
                json!({"tracks":[{"title":"Synthetic catalog result"}]}),
            ),
            (
                "youtube_upload_dates",
                json!({"videoIds":["abcdefghijk"]}),
                json!({"dates":{"abcdefghijk":"2026-02-02"}}),
            ),
        ] {
            let permitted = complete_offline_catalog_read(
                &remote,
                &token,
                name,
                args.clone(),
                reply.clone(),
                || {},
            )
            .await;
            assert_eq!(permitted["structuredContent"]["result"], reply, "{name}");

            let refused = complete_offline_catalog_read(
                &remote,
                &token,
                name,
                args.clone(),
                reply.clone(),
                || {
                    host.devices
                        .set_guest_permissions(&guest.id, withdrawn.clone())
                        .unwrap();
                    if name == "browse_youtube_channel_videos" {
                        host.devices
                            .set_guest_permissions(&guest.id, allowed.clone())
                            .unwrap();
                    }
                },
            )
            .await;
            assert_eq!(
                refused["structuredContent"]["error"]["code"],
                ErrorCode::TokenScopeDenied.as_str(),
                "{name}"
            );
            assert!(
                refused["structuredContent"].get("result").is_none(),
                "{name}"
            );

            host.devices
                .set_guest_permissions(&guest.id, allowed.clone())
                .unwrap();
            let owner = complete_offline_catalog_read(
                &remote,
                &owner_token,
                name,
                args,
                reply.clone(),
                || {
                    host.devices
                        .set_guest_permissions(&guest.id, withdrawn.clone())
                        .unwrap();
                },
            )
            .await;
            assert_eq!(owner["structuredContent"]["result"], reply, "{name}");
            host.devices
                .set_guest_permissions(&guest.id, allowed.clone())
                .unwrap();
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn guest_radio_ignores_a_shared_lyrics_id_and_checks_the_live_grant_after_lookup() {
        use burrata_core::models::{LocalAsset, Track};
        use burrata_providers::lyrics::{ApiRecord, TEST_RECORD};
        use sha2::{Digest, Sha256};

        static FIXTURE: burrata_service::handlers::TaskContext =
            burrata_service::handlers::TaskContext {
                capture: || {
                    RADIO_FIXTURE
                        .try_with(|fixture| {
                            Box::new(fixture.clone()) as Box<dyn std::any::Any + Send>
                        })
                        .ok()
                },
                wrap: |value, work| {
                    let (record, pause) = *value.downcast::<RadioFixture>().unwrap();
                    Box::pin(async move {
                        let result = TEST_RECORD.scope(("42".into(), record), work).await;
                        if let Some((devices, perms)) = pause {
                            devices
                                .set_guest_sharing(Some(perms), None, None, true)
                                .unwrap();
                        }
                        result
                    })
                },
            };
        burrata_service::handlers::register_task_context(&FIXTURE);

        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let host = crate::start(config).await.unwrap();
        let remote = RemoteState::new(
            host.service.clone(),
            host.devices.clone(),
            RemotePolicy {
                remote_manage: false,
            },
            host.web.signer(),
        );
        let perms = crate::guest_access::GuestPermissions {
            search_online: true,
            library_access: Some(crate::guest_access::GuestLibraryAccess {
                saved_library: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let (_, token) = host
            .devices
            .create_guest("guest-radio-lyrics", Tier::Read, None, Some(perms.clone()))
            .unwrap();
        let device = host.devices.authenticate(&token).unwrap();

        let audio = dir.path().canonicalize().unwrap().join("fixture.flac");
        let bytes = b"synthetic audio identity fixture";
        std::fs::write(&audio, bytes).unwrap();
        std::fs::write(audio.with_extension("lrc"), "[00:01] Shared file fixture").unwrap();
        let track = Track {
            id: "local:radio-lyrics-fixture".into(),
            provider: "local".into(),
            provider_id: "radio-lyrics-fixture".into(),
            title: "Shared fixture".into(),
            artist: "Shared fixture artist".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        let store = &host.service.ctx.store;
        store.save_track(&track).unwrap();
        store
            .save_asset(&LocalAsset {
                id: "asset-radio-lyrics-fixture".into(),
                recording_id: track.id.clone(),
                path: audio.to_str().unwrap().into(),
                hash: format!("{:x}", Sha256::digest(bytes)),
                source_codec: "flac".into(),
                final_codec: "flac".into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: track.duration_seconds,
                size_bytes: None,
                bitrate_origin: None,
                processing: "fixture".into(),
                track: track.clone(),
            })
            .unwrap();

        let read = async |visible: Value| {
            let call = serde_json::from_value(json!({
                "name": "get_lyrics", "arguments": {"visibleTrack": visible}
            }))
            .unwrap();
            gated_call(
                &mut None, &remote, &device, &call, false, None, false, false,
            )
            .await
        };
        let record = ApiRecord {
            track_name: "Public fixture song".into(),
            artist_name: "Public fixture artist".into(),
            album_name: None,
            duration: 200.,
            instrumental: false,
            synced_lyrics: Some("[00:01] Public radio fixture".into()),
            plain_lyrics: None,
        };
        let stored = RADIO_FIXTURE
            .scope(
                (record.clone(), None),
                read(json!({
                    "trackId": track.id, "trackName": track.title,
                    "artistName": track.artist, "durationSeconds": 180.
                })),
            )
            .await
            .unwrap();
        assert_eq!(stored["provider"], "localLrc");
        assert_eq!(stored["lines"][0]["text"], "Shared file fixture");

        let visible = json!({
            "trackId": track.id, "trackName": "Public fixture song",
            "artistName": "Public fixture artist", "radio": true, "durationSeconds": 0.
        });
        let radio = RADIO_FIXTURE
            .scope((record.clone(), None), read(visible.clone()))
            .await
            .unwrap();
        assert_eq!(radio["plainLyrics"], "Public radio fixture");
        assert_eq!(radio["status"], "unsynced");

        let error = RADIO_FIXTURE
            .scope(
                (record, Some((host.devices.clone(), perms.clone()))),
                read(visible),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::TokenScopeDenied);
        assert!(host.devices.paused(&device.id));
        assert_eq!(host.devices.guest_permissions(&device.id), Some(perms));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_device_that_vanished_during_event_setup_ends_the_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(crate::tokens::TokenStore::open(dir.path()).unwrap());
        // Authenticated by the middleware, revoked before the handler looked
        // the device up again: there is no device any more.
        let gone = watch_device(&devices, None);
        tokio::time::timeout(Duration::from_millis(200), gone)
            .await
            .expect("an unresolvable credential is treated as revoked at once");
        // A live device keeps its subscription until it is revoked.
        let (info, _) = devices.create("tablet", crate::tokens::Tier::Read).unwrap();
        let live = watch_device(
            &devices,
            Some(Device {
                id: info.id.clone(),
                name: info.name.clone(),
                tier: info.tier,
                sync_allowed: info.sync_allowed,
                device_type: info.device_type,
                permissions: None,
            }),
        );
        let mut live = std::pin::pin!(live);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), live.as_mut())
                .await
                .is_err()
        );
        devices.revoke(&info.id).unwrap();
        tokio::time::timeout(Duration::from_secs(1), live)
            .await
            .expect("revocation ends it");
    }
}
