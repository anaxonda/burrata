//! Held Linux ownership witness for the private Weston broker.
use gtk::prelude::*;
use serde::Serialize;
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};
use webkit2gtk::{LoadEvent, WebViewExt};

const MAX_EVENTS: usize = 8;

#[link(name = "gdk-3")]
extern "C" {
    fn gdk_wayland_window_get_wl_surface(window: *mut gtk::gdk::ffi::GdkWindow) -> *mut c_void;
}

#[link(name = "wayland-client")]
extern "C" {
    fn wl_proxy_get_id(proxy: *mut c_void) -> u32;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Launch {
    nonce: String,
    pid: u32,
    start_ticks: u64,
}

impl Launch {
    fn from_opt_in() -> Option<Self> {
        if std::env::var("BURRATA_MULTI_INSTANCE").ok().as_deref() != Some("1")
            || std::env::var("GDK_BACKEND").ok().as_deref() != Some("wayland")
        {
            return None;
        }
        let nonce = std::env::var("BURRATA_HELD_STARTUP_SURFACE").ok()?;
        if nonce.len() != 32
            || !nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let start_ticks = stat
            .rsplit_once(") ")?
            .1
            .split_whitespace()
            .nth(19)?
            .parse()
            .ok()?;
        if start_ticks == 0 {
            return None;
        }
        Some(Self {
            nonce,
            pid: std::process::id(),
            start_ticks,
        })
    }
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum Lifecycle {
    SurfaceMapped { resource_id: u32 },
    DocumentCommitted { generation: u32 },
    Revoked { reason: Revoke },
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum Revoke {
    AlreadyMapped,
    SurfaceUnavailable,
    Unmapped,
    Destroyed,
    UnexpectedLoad,
    LoadFailed,
    WebProcessTerminated,
    BufferOverflow,
    ConstructorHookMissing,
}

#[derive(Serialize)]
struct Witness {
    launch: Launch,
    events: Vec<Lifecycle>,
}

static WITNESS: OnceLock<Mutex<Witness>> = OnceLock::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);

fn record(event: Lifecycle) {
    if let Some(Ok(mut witness)) = WITNESS.get().map(Mutex::lock) {
        if matches!(witness.events.last(), Some(Lifecycle::Revoked { .. })) {
            return;
        }
        if witness.events.len() >= MAX_EVENTS {
            witness.events.clear();
            witness.events.push(Lifecycle::Revoked {
                reason: Revoke::BufferOverflow,
            });
        } else {
            witness.events.push(event);
        }
        send_private_witness(&witness);
    }
}

// The receiver authenticates the kernel sender credentials and matches them
// to the launch identity. The socket is scoped to the private diagnostics.
fn send_private_witness(witness: &Witness) {
    use std::os::unix::net::UnixDatagram;

    let Some(path) = std::env::var_os("BURRATA_HELD_FRAME_WITNESS_SOCKET") else {
        return;
    };
    let sent = serde_json::to_vec(witness).ok().is_some_and(|data| {
        data.len() <= 4096
            && UnixDatagram::unbound().is_ok_and(|socket| {
                socket.set_nonblocking(true).is_ok()
                    && socket
                        .send_to(&data, path)
                        .is_ok_and(|size| size == data.len())
            })
    });
    if !sent {
        // An opted-in launch cannot certify lifecycle after delivery loss.
        std::process::abort();
    }
}

/// For the in-process private broker only. No transport is registered.
#[allow(dead_code)]
pub(crate) fn broker_witness() -> Option<serde_json::Value> {
    let witness = WITNESS.get()?.lock().ok()?;
    serde_json::to_value(&*witness).ok()
}

#[derive(Default)]
enum Document {
    #[default]
    Waiting,
    Loading,
    Committed,
}

fn revoke(revoked: &Cell<bool>, reason: Revoke) {
    if !revoked.replace(true) {
        record(Lifecycle::Revoked { reason });
    }
}

fn surface_id(window: &gtk::ApplicationWindow) -> Option<u32> {
    use gtk::glib::translate::ToGlibPtr;

    let native = window.window()?;
    if native.display().type_().name() != "GdkWaylandDisplay" {
        return None;
    }
    // Borrowed from the live GTK window and queried synchronously on the GTK
    // thread. Neither the object pointer nor a client-supplied ID leaves here.
    let surface = unsafe { gdk_wayland_window_get_wl_surface(native.to_glib_none().0) };
    if surface.is_null() {
        return None;
    }
    let id = unsafe { wl_proxy_get_id(surface) };
    (id != 0).then_some(id)
}

/// Arm on the Tauri/GTK thread before the default window constructor runs.
pub(crate) fn prepare(context: &mut tauri::Context<tauri::Wry>) {
    let Some(launch) = Launch::from_opt_in() else {
        return;
    };
    let Some(main) = context
        .config_mut()
        .app
        .windows
        .iter_mut()
        .find(|window| window.label == "main" && window.create)
    else {
        return;
    };
    if WITNESS
        .set(Mutex::new(Witness {
            launch,
            events: Vec::new(),
        }))
        .is_err()
    {
        return;
    }
    let was_visible = main.visible;
    if !wry::arm_held_main_webview_hook(move |view, parent| attach(view, parent, was_visible)) {
        record(Lifecycle::Revoked {
            reason: Revoke::ConstructorHookMissing,
        });
        return;
    }
    main.visible = false;
}

/// Application setup occurs after constructor callbacks. A missing callback
/// can never produce a valid witness or restore diagnostic visibility here.
pub(crate) fn verify_installation() {
    if WITNESS.get().is_some() && !INSTALLED.load(Ordering::Acquire) {
        record(Lifecycle::Revoked {
            reason: Revoke::ConstructorHookMissing,
        });
    }
}

fn attach(webview: &webkit2gtk::WebView, parent: &gtk::Widget, was_visible: bool) {
    let Some(window) = parent
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::ApplicationWindow>().ok())
    else {
        record(Lifecycle::Revoked {
            reason: Revoke::SurfaceUnavailable,
        });
        return;
    };
    if window.is_mapped() || window.is_visible() || webview.is_mapped() {
        record(Lifecycle::Revoked {
            reason: Revoke::AlreadyMapped,
        });
        return;
    }
    if webview.is_loading() {
        record(Lifecycle::Revoked {
            reason: Revoke::UnexpectedLoad,
        });
        return;
    }
    let revoked = Rc::new(Cell::new(false));
    let mapped = Rc::clone(&revoked);
    window.connect_map(move |window| {
        if !mapped.get() {
            if let Some(resource_id) = surface_id(window) {
                record(Lifecycle::SurfaceMapped { resource_id });
            } else {
                revoke(&mapped, Revoke::SurfaceUnavailable);
            }
        }
    });
    let unmapped = Rc::clone(&revoked);
    window.connect_unmap(move |_| revoke(&unmapped, Revoke::Unmapped));
    let destroyed = Rc::clone(&revoked);
    window.connect_destroy(move |_| revoke(&destroyed, Revoke::Destroyed));
    let view_unmapped = Rc::clone(&revoked);
    webview.connect_unmap(move |_| revoke(&view_unmapped, Revoke::Unmapped));
    let view_destroyed = Rc::clone(&revoked);
    webview.connect_destroy(move |_| revoke(&view_destroyed, Revoke::Destroyed));
    let document = RefCell::new(Document::default());
    let changed = Rc::clone(&revoked);
    webview.connect_load_changed(move |_, event| {
        if changed.get() {
            return;
        }
        let mut state = document.borrow_mut();
        match (&*state, event) {
            (Document::Waiting, LoadEvent::Started) => *state = Document::Loading,
            (Document::Loading, LoadEvent::Committed) => {
                *state = Document::Committed;
                record(Lifecycle::DocumentCommitted { generation: 1 });
            }
            (Document::Committed, LoadEvent::Finished) => {}
            _ => revoke(&changed, Revoke::UnexpectedLoad),
        }
    });
    let failed = Rc::clone(&revoked);
    webview.connect_load_failed(move |_, _, _, _| {
        revoke(&failed, Revoke::LoadFailed);
        false
    });
    webview.connect_web_process_terminated(move |_, _| {
        revoke(&revoked, Revoke::WebProcessTerminated);
    });
    // The Wry constructor invokes this callback before insertion and initial
    // navigation. Attach every observer before restoring prior visibility.
    INSTALLED.store(true, Ordering::Release);
    if was_visible {
        window.show();
    }
}
