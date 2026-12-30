//! Tells the shared audio-quality logic whether the active network is metered (mobile data), so the
//! "On mobile data" streaming-quality choice applies. Polled over JNI, and
//! a metered Wi-Fi hotspot counts as mobile data on purpose.

use std::time::Duration;

#[cfg(target_os = "android")]
fn active_network_metered(require_online: bool) -> Result<bool, String> {
    use jni::objects::{JObject, JValue};
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let name = env.new_string("connectivity").map_err(|e| e.to_string())?;
    let manager = env
        .call_method(
            &context,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&name)],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            let _ = env.exception_clear();
            e.to_string()
        })?;
    let network = env
        .call_method(&manager, "getActiveNetwork", "()Landroid/net/Network;", &[])
        .and_then(|v| v.l())
        .unwrap_or_else(|_| {
            let _ = env.exception_clear();
            JObject::null()
        });
    if require_online {
        if network.is_null() {
            return Err("Offline".into());
        }
        let caps = env
            .call_method(
                &manager,
                "getNetworkCapabilities",
                "(Landroid/net/Network;)Landroid/net/NetworkCapabilities;",
                &[JValue::Object(&network)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                let _ = env.exception_clear();
                e.to_string()
            })?;
        // NET_CAPABILITY_VALIDATED (API 23) means Android verified internet access.
        if caps.is_null()
            || !env
                .call_method(&caps, "hasCapability", "(I)Z", &[JValue::Int(16)])
                .and_then(|v| v.z())
                .map_err(|e| {
                    let _ = env.exception_clear();
                    e.to_string()
                })?
        {
            return Err("Offline".into());
        }
    }
    let metered = env
        .call_method(&manager, "isActiveNetworkMetered", "()Z", &[])
        .and_then(|v| v.z())
        .map_err(|e| {
            let _ = env.exception_clear();
            e.to_string()
        })?;
    if require_online {
        return Ok(metered);
    }
    let power = env.new_string("power").map_err(|e| e.to_string())?;
    let saver = env
        .call_method(
            &context,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&power)],
        )
        .and_then(|v| v.l())
        .and_then(|power| env.call_method(power, "isPowerSaveMode", "()Z", &[]))
        .and_then(|v| v.z())
        .unwrap_or_else(|_| {
            let _ = env.exception_clear();
            true
        });
    let handle = if network.is_null() {
        0
    } else {
        env.call_method(network, "getNetworkHandle", "()J", &[])
            .and_then(|v| v.j())
            .unwrap_or_else(|_| {
                let _ = env.exception_clear();
                0
            })
    };
    burrata_core::audio_quality::set_background_conditions(metered || handle == 0, saver, handle);
    Ok(metered)
}

#[cfg(not(target_os = "android"))]
fn active_network_metered(_require_online: bool) -> Result<bool, String> {
    Ok(false)
}

/// A failed read keeps the last known state rather than flipping quality unexpectedly.
pub(crate) fn apply(reading: Result<bool, String>) {
    #[cfg(target_os = "android")]
    if reading.is_err() {
        burrata_core::audio_quality::set_background_conditions(true, true, 0);
    }
    if let Ok(metered) = reading {
        burrata_core::audio_quality::set_on_mobile_data(metered);
    }
}

pub(crate) fn spawn_monitor() {
    #[cfg(target_os = "android")]
    let _ = burrata_core::audio_quality::UNMETERED_NOW.set(|| {
        let allowed = matches!(active_network_metered(true), Ok(false));
        if !allowed {
            invalidate_album_network();
        }
        allowed
    });
    let _ = burrata_service::app_update::MOBILE_NETWORK_ALLOWED
        .set(|| matches!(active_network_metered(true), Ok(false)));
    tokio::spawn(async {
        loop {
            apply(active_network_metered(false));
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::audio_quality::{current_target, StreamingQuality};

    #[test]
    fn metered_network_switches_to_the_mobile_choice_and_errors_keep_the_last_state() {
        let mut settings = burrata_core::models::Settings::default();
        settings.streaming_quality = StreamingQuality::Best;
        settings.streaming_quality_mobile = Some(StreamingQuality::DataSaver);
        burrata_core::audio_quality::apply_settings(&settings);
        apply(Ok(true));
        assert_eq!(current_target().quality, StreamingQuality::DataSaver);
        apply(Err("no connectivity service".into()));
        assert_eq!(current_target().quality, StreamingQuality::DataSaver);
        apply(Ok(false));
        assert_eq!(current_target().quality, StreamingQuality::Best);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_burrata_discovery_MainActivity_syncNetwork(
    _: jni::JNIEnv,
    _: jni::objects::JObject,
    visible: jni::sys::jboolean,
    unmetered: jni::sys::jboolean,
) {
    burrata_service::device_sync::mobile_state(visible != 0, unmetered != 0);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_burrata_discovery_PlaybackService_albumNetworkChanged(
    _: jni::JNIEnv,
    _: jni::objects::JObject,
) {
    invalidate_album_network();
}

#[cfg(target_os = "android")]
fn invalidate_album_network() {
    // Wake even if a poll sees the same handle again. Only the permission
    // to use unmetered data expires here, not the battery reading.
    burrata_core::audio_quality::BACKGROUND.send_modify(|state| state.0 = true);
}
