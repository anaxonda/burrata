//! A guest saving a concert song, alone and in a zip file, from a synthetic archive server.
use crate::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, InviteRequest},
    net_policy::{TEST_HOST, TEST_SERVER},
    start,
    web::Role,
    DaemonConfig,
};
use burrata_providers::relisten::Relisten;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ARTIST: &str = "artist_00000000000000000000000001";
const SHOW: &str = "show_00000000000000000000000002";
const TAPE: &str = "source_00000000000000000000000003";

async fn seed() {
    let artist = json!({"id": ARTIST, "name": "Fixture Band", "slug": "fixture-band"});
    let song = json!({"id": format!("track_{:026}", 11), "artist_id": ARTIST, "show_id": SHOW,
        "source_id": TAPE, "track_position": 1, "title": "Track 1", "duration": 211,
        "flac_url": "https://archive.org/download/a/11.flac"});
    let show = json!({"id": SHOW, "artist_id": ARTIST, "display_date": "1977-05-08",
        "sources": [{"id": TAPE, "artist_id": ARTIST, "show_id": SHOW, "recording_type": "SBD",
            "sets": [{"index": 1, "tracks": [song]}]}]});
    let relisten = Relisten::shared().unwrap();
    relisten
        .seed_show(&artist.to_string(), &show.to_string())
        .await
        .unwrap();
    // The archive hands the file to one of its own servers.
    relisten.set_test_hop(Arc::new(|url| {
        Box::pin(async move {
            Ok(if url.host_str() == Some("archive.org") {
                (302, Some(format!("https://{TEST_HOST}/11.flac")))
            } else {
                (200, None)
            })
        })
    }));
}

/// The archive's file server: one file, whole or in a byte range. Returns the paths asked.
async fn archive(audio: Vec<u8>) -> Arc<Mutex<Vec<String>>> {
    let certified = rcgen::generate_simple_self_signed(vec![TEST_HOST.to_owned()]).unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![certified.cert.der().clone()],
        tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(
            certified.key_pair.serialize_der(),
        )
        .into(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *TEST_SERVER.lock().unwrap() = Some((
        listener.local_addr().unwrap(),
        certified.cert.pem().into_bytes(),
    ));
    let served = Arc::new(Mutex::new(Vec::new()));
    let log = served.clone();
    let audio = Arc::new(audio);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let (acceptor, audio, log) = (acceptor.clone(), audio.clone(), log.clone());
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let mut request = [0u8; 4096];
                let read = tls.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                let mut words = request.split_whitespace();
                let method = words.next().unwrap_or_default();
                log.lock()
                    .unwrap()
                    .push(words.next().unwrap_or_default().to_owned());
                let range = request
                    .split("\r\nrange: bytes=")
                    .nth(1)
                    .and_then(|value| value.split("\r\n").next())
                    .and_then(|value| value.split_once('-'))
                    .and_then(|(from, to)| {
                        let from: usize = from.parse().ok()?;
                        let to = to.parse().unwrap_or(audio.len() - 1).min(audio.len() - 1);
                        (from <= to).then_some((from, to))
                    });
                let (status, body) = match range {
                    Some((from, to)) => (
                        format!(
                            "206 Partial Content\r\nContent-Range: bytes {from}-{to}/{}",
                            audio.len()
                        ),
                        &audio[from..=to],
                    ),
                    None => ("200 OK".into(), &audio[..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(head.as_bytes()).await;
                if method != "head" {
                    let _ = tls.write_all(body).await;
                }
                let _ = tls.shutdown().await;
                // Closing with the client's bytes unread resets the connection, and the
                // client then loses what it had not yet read of the answer.
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    tokio::io::copy(tls.get_mut().0, &mut tokio::io::sink()),
                )
                .await;
            });
        }
    });
    served
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_with_permission_saves_a_concert_song_and_a_zip_of_it() {
    let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut config = DaemonConfig::new(dirs.0.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    seed().await;
    let sample = dirs.1.path().join("tone.flac");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=211"])
        .args(["-ar", "8000", "-ac", "1"])
        .arg(&sample)
        .status()
        .unwrap();
    assert!(made.success());
    let served = archive(std::fs::read(&sample).unwrap()).await;

    let mut config = EmbeddedConfig::new(dirs.1.path().to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.remote_manage = true;
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    let host = start_embedded(daemon.service.ctx.clone(), daemon.bus.clone(), config)
        .await
        .unwrap();
    let pem = std::fs::read(dirs.1.path().join("tls/cert.pem")).unwrap();
    let http = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{}", host.addr().port());
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired: Value = http
        .post(format!("{base}/v1/pair/device"))
        .json(&json!({"code": invite["code"], "name": "owner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let set: Value = http
        .post(format!("{base}/v1/call"))
        .bearer_auth(paired["token"].as_str().unwrap())
        .json(
            &json!({"name": "set_guest_access", "arguments": {"permissions":
            {"library": {"mode": "none"}, "searchOnline": true, "saveToDevice": true}}}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(set["isError"], false, "{set}");
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let joined = http
        .post(format!("{base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", &base)
        .json(&json!({"code": invite["code"], "name": "Ann", "client": "web"}))
        .send()
        .await
        .unwrap();
    let cookie = joined.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let get = |path: String| {
        http.get(format!("{base}{path}"))
            .header("cookie", &cookie)
            .header("origin", &base)
            .send()
    };

    let key = |id: &str| id.rsplit('_').next().unwrap().to_owned();
    let id = format!(
        "relisten:{}.{}.{}.{:026}",
        key(ARTIST),
        key(SHOW),
        key(TAPE),
        11
    );
    let answer = get(format!("/v1/stream/{}/download", id.replace(':', "%3A")))
        .await
        .unwrap();
    let status = answer.status().as_u16();
    let sent = format!("{:?}", answer.headers());
    let body = answer.bytes().await.unwrap();
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert!(
        body.starts_with(b"fLaC"),
        "not the tape's own format: {} bytes, begins {:?}; {sent}",
        body.len(),
        String::from_utf8_lossy(&body[..body.len().min(32)])
    );
    assert!(served.lock().unwrap().iter().all(|path| path == "/11.flac"));
    assert!(!served.lock().unwrap().is_empty());

    let started: Value = http
        .post(format!("{base}/v1/zip"))
        .header("cookie", &cookie)
        .header("origin", &base)
        .header("x-burrata-request", "1")
        .json(&json!({"tracks": [{"id": id}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job = started["id"]
        .as_str()
        .expect("a zip was started")
        .to_owned();
    let mut zip = Value::Null;
    for _ in 0..600 {
        zip = get(format!("/v1/zip/{job}"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if zip["state"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(zip["state"], "ready", "{zip}");
    assert_eq!(zip["failed"], 0, "{zip}");
    let file = get(format!("/v1/stream/zip%3A{job}/download"))
        .await
        .unwrap();
    assert_eq!(file.status().as_u16(), 200);
    let file = file.bytes().await.unwrap();
    assert!(file.starts_with(b"PK"));
    assert!(file.len() > std::fs::metadata(&sample).unwrap().len() as usize / 2);

    host.stop().await;
    daemon.shutdown().await;
    *TEST_SERVER.lock().unwrap() = None;
}
