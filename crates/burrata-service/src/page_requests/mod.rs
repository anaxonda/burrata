//! What the page may be asked to do, moved out of the desktop app so that the daemon asks in the
//! same words and checks the replies the same way.
use crate::ErrorCode;
use burrata_core::{
    artist_ref::ArtistRef,
    event_sink::{try_emit, EventSink},
    models::Track,
};
use burrata_engine::playback::PlaybackService;
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;
use uuid::Uuid;

mod bridge;
mod controls;
mod error;
mod layout;
mod navigation;
mod startup;
pub use bridge::*;
pub use controls::*;
pub use error::*;
pub use layout::*;
pub use navigation::*;
pub use startup::*;
