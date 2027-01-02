//! A folder that is added is indexed into the library with no import step, and a file that appears later is picked up by the watcher.
use burrata_daemon::{start, DaemonConfig};
use serde_json::{json, Value};
use std::time::Duration;

fn wav(title: &str) -> Vec<u8> {
    let data = vec![0u8; 16000];
    let mut text = title.as_bytes().to_vec();
    text.push(0);
    if text.len() % 2 == 1 {
        text.push(0);
    }
    let mut list = b"INFOINAM".to_vec();
    list.extend((text.len() as u32).to_le_bytes());
    list.extend(text);
    let mut out = b"RIFF".to_vec();
    out.extend((4 + 24 + 8 + data.len() as u32 + 8 + list.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(8000u32.to_le_bytes());
    out.extend(16000u32.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out.extend(b"LIST");
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(list);
    out
}

async fn until(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    for _ in 0..100 {
        if ready().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_added_folder_is_indexed_and_watched_without_an_import_step() {
    if std::process::Command::new("ffprobe")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("ffprobe not installed: skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    std::fs::create_dir_all(music.join("Album")).unwrap();
    std::fs::write(music.join("Album/one.wav"), wav("One")).unwrap();
    std::fs::write(music.join("two.wav"), wav("Two")).unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    let call = |tool: &'static str, args: Value| async move {
        burrata_service::handlers::call(ctx, tool, args).await
    };
    let added = call("add_directory_root", json!({"path": music}))
        .await
        .unwrap();
    let root_id = added["root"]["id"].as_str().unwrap().to_owned();

    let status = {
        let root_id = root_id.clone();
        move || {
            let root_id = root_id.clone();
            async move {
                call("get_folder_index_status", json!({"rootId": root_id}))
                    .await
                    .unwrap()["items"][0]
                    .clone()
            }
        }
    };
    until("the first index pass", async || {
        let s = status().await;
        s["state"] == "done" && s["added"] == 2
    })
    .await;
    assert_eq!(ctx.store.list_assets().unwrap().len(), 2);

    // No import step exists any more.
    assert!(
        call("preview_local_folder_import", json!({"rootId": root_id}))
            .await
            .is_err()
    );

    // A file that appears later is picked up by the watcher, with no call from anyone.
    std::fs::write(music.join("Album/three.wav"), wav("Three")).unwrap();
    // The file's row is written before its pass ends, so wait for both.
    until("the watcher to index the new file", async || {
        ctx.store.list_assets().unwrap().len() == 3 && status().await["state"] == "done"
    })
    .await;

    // Removing the folder from the library's roots stops watching and keeps the tracks.
    call("remove_directory_root", json!({"rootId": root_id}))
        .await
        .unwrap();
    assert_eq!(ctx.store.list_assets().unwrap().len(), 3);
    daemon.shutdown().await;
}
