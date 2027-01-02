//! The host's own catalog keys never travel with a guest's call, on whatever thread it runs.
use burrata_daemon::{start, DaemonConfig};
use burrata_providers::connections::{ConnectionSettings, ConnectionUpdate};
use burrata_service::{
    artist_support::artist_credentials, handlers::run_off_workers, CommandError, ServiceCtx,
};
use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

fn probe<'a>(
    ctx: &'a ServiceCtx,
    _name: &'a str,
    _arguments: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let credentials = artist_credentials(ctx.connections.clone())
            .await
            .map_err(CommandError::failed)?;
        Ok(json!({
            "discogs": credentials.discogs_token.is_some(),
            "lastfm": credentials.lastfm_api_key.is_some(),
            "thread": format!("{:?}", std::thread::current().id()),
        }))
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_call_carries_no_catalog_key_even_on_another_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    ctx.connections
        .update(ConnectionUpdate {
            settings: ConnectionSettings {
                discogs_enabled: true,
                lastfm_enabled: true,
                ..ConnectionSettings::default()
            },
            slskd_api_key: None,
            discogs_token: Some("discogs-test-token".into()),
            lastfm_api_key: Some("lastfm-test-key".into()),
            acoustid_api_key: None,
            setlistfm_api_key: None,
            lyrics_translation_api_key: None,
            session_only: false,
        })
        .unwrap();

    let owner = artist_credentials(ctx.connections.clone()).await.unwrap();
    assert!(owner.discogs_token.is_some() && owner.lastfm_api_key.is_some());
    let moved = run_off_workers(probe, ctx, "probe", json!({}))
        .await
        .unwrap();
    assert_eq!(moved["discogs"], true, "{moved}");

    let (here, guest, moved) = GUEST_CALLER
        .scope(GuestSearchScope::default(), async {
            let here = format!("{:?}", std::thread::current().id());
            let guest = artist_credentials(ctx.connections.clone()).await.unwrap();
            let moved = run_off_workers(probe, ctx, "probe", json!({}))
                .await
                .unwrap();
            (here, guest, moved)
        })
        .await;
    assert!(guest.discogs_token.is_none() && guest.lastfm_api_key.is_none());
    assert_eq!(moved["discogs"], false, "{moved}");
    assert_eq!(moved["lastfm"], false, "{moved}");
    assert_ne!(
        moved["thread"],
        json!(here),
        "the call did not move threads"
    );
    let grant = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let live = grant.clone();
    let scope = GuestSearchScope {
        catalog_access: Some(std::sync::Arc::new(move || {
            live.load(std::sync::atomic::Ordering::Acquire)
        })),
        ..Default::default()
    };
    GUEST_CALLER
        .scope(scope, async {
            for allowed in [true, false] {
                grant.store(allowed, std::sync::atomic::Ordering::Release);
                let result = run_off_workers(probe, ctx, "probe", json!({}))
                    .await
                    .unwrap();
                assert_eq!(result["discogs"], allowed);
                assert_eq!(result["lastfm"], allowed);
            }
        })
        .await;
    daemon.shutdown().await;
}
