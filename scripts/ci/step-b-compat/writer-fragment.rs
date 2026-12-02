// Review-only insertion into the existing B test immediately after checkpoint.into_inner().
// Keep the upstream assertions. Send no payload to stdout or to the eight-command CI archive.
if let Some(output) = std::env::var_os("BURRATA_HELD_B_CHECKPOINT_OUT") {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .expect("create fresh private checkpoint evidence file");
    serde_json::to_writer(
        &mut file,
        &json!({ "queue": &queue_after, "session": &session_after }),
    )
    .expect("serialize the real B checkpoint callback values");
    file.write_all(b"\n").expect("terminate checkpoint record");
    file.sync_all().expect("sync private checkpoint evidence");
}
