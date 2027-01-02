//! Window size, and what the page reports about its layout, media and queue controls.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeWindowRequest {
    pub width: u32,
    pub height: u32,
    pub restore_maximized: Option<bool>,
}

pub fn parse_resize_window_request(arguments: &Value) -> Result<ResizeWindowRequest, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("arguments must be an object"))?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "width" | "height" | "restoreMaximized"))
    {
        return Err(ToolError::bad("Unsupported resize_app_window argument"));
    }
    let dimension = |key: &str, minimum: u64, maximum: u64| -> Result<u32, ToolError> {
        let value = object
            .get(key)
            .and_then(Value::as_u64)
            .filter(|value| (minimum..=maximum).contains(value))
            .ok_or_else(|| {
                ToolError::bad(format!(
                    "{key} must be an integer from {minimum} through {maximum}"
                ))
            })?;
        Ok(value as u32)
    };
    let restore_maximized = object
        .get("restoreMaximized")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| ToolError::bad("restoreMaximized must be a boolean"))
        })
        .transpose()?;
    Ok(ResizeWindowRequest {
        width: dimension("width", 320, 7680)?,
        height: dimension("height", 240, 4320)?,
        restore_maximized,
    })
}

pub const PLAYBACK_LAYOUT_ROLES: &[&str] = &[
    "footer",
    "now_playing",
    "transport",
    "next_recording",
    "scrubber",
    "right",
    "quality",
    "error",
    "queue_panel",
    "queue_header",
    "queue_title",
    "identify",
    "queue_close",
    "panel_close",
    "expanded_player",
    "expanded_artwork",
    "expanded_close",
    "expanded_cards",
];
pub const REQUIRED_PLAYBACK_LAYOUT_ROLES: &[&str] =
    &["footer", "now_playing", "transport", "scrubber", "right"];
pub const PLAYBACK_TRACK_LIST_ROLES: &[&str] =
    &["search", "library", "history", "artist", "remote"];
pub const MAX_PLAYBACK_TRACK_LIST_ROWS: u64 = 10_000;
pub fn sanitize_track_list_counts(report: &Value) -> Result<Vec<Value>, ToolError> {
    let empty = || {
        PLAYBACK_TRACK_LIST_ROLES
            .iter()
            .map(|role| json!({"role":role,"visibleRows":0,"playing":0,"paused":0,"buffering":0}))
            .collect::<Vec<_>>()
    };
    let Some(raw) = report.get("trackListsCounts") else {
        return Ok(empty());
    };
    let raw = raw
        .as_array()
        .filter(|items| items.len() == PLAYBACK_TRACK_LIST_ROLES.len())
        .ok_or_else(|| ToolError::bad("Invalid playback track list counts"))?;
    let mut counts = std::collections::HashMap::new();
    for item in raw {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| PLAYBACK_TRACK_LIST_ROLES.contains(role))
            .ok_or_else(|| ToolError::bad("Invalid playback track list role"))?;
        let count = |key: &str| {
            item.get(key)
                .and_then(Value::as_u64)
                .filter(|value| *value <= MAX_PLAYBACK_TRACK_LIST_ROWS)
                .ok_or_else(|| ToolError::bad(format!("Invalid playback track list {key}")))
        };
        let visible_rows = count("visibleRows")?;
        let playing = count("playing")?;
        let paused = count("paused")?;
        let buffering = count("buffering")?;
        let optional_count = |key: &str| item.get(key).map(|_| count(key)).transpose();
        let loaded_logical_rows = optional_count("loadedLogicalRows")?;
        let visible_selected_rows = optional_count("visibleSelectedRows")?;
        let visible_checkboxes = optional_count("visibleCheckboxes")?;
        let visible_checked_checkboxes = optional_count("visibleCheckedCheckboxes")?;
        let visible_reorder_handles = optional_count("visibleReorderHandles")?;
        if playing > visible_rows || paused > visible_rows || buffering > visible_rows {
            return Err(ToolError::bad(
                "Playback track state count exceeds visible rows",
            ));
        }
        if visible_selected_rows.is_some_and(|selected| selected > visible_rows)
            || visible_checkboxes.is_some_and(|checkboxes| checkboxes > visible_rows)
            || visible_checked_checkboxes
                .is_some_and(|checked| checked > visible_checkboxes.unwrap_or(visible_rows))
            || visible_reorder_handles.is_some_and(|handles| handles > visible_rows)
        {
            return Err(ToolError::bad(
                "Playback track control count exceeds visible or loaded rows",
            ));
        }
        let mut sanitized = json!({"role":role,"visibleRows":visible_rows,"playing":playing,"paused":paused,"buffering":buffering});
        for (key, value) in [
            ("loadedLogicalRows", loaded_logical_rows),
            ("visibleSelectedRows", visible_selected_rows),
            ("visibleCheckboxes", visible_checkboxes),
            ("visibleCheckedCheckboxes", visible_checked_checkboxes),
            ("visibleReorderHandles", visible_reorder_handles),
        ] {
            if let Some(value) = value {
                sanitized[key] = json!(value);
            }
        }
        if counts.insert(role, sanitized).is_some() {
            return Err(ToolError::bad("Duplicate playback track list role"));
        }
    }
    if counts.len() != PLAYBACK_TRACK_LIST_ROLES.len() {
        return Err(ToolError::bad("Incomplete playback track list counts"));
    }
    Ok(PLAYBACK_TRACK_LIST_ROLES
        .iter()
        .map(|role| counts.remove(role).expect("validated track list role"))
        .collect())
}
pub fn bounded_metric(value: &Value, key: &str, max: f64) -> Result<f64, ToolError> {
    let number = value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0. && *n <= max)
        .ok_or_else(|| ToolError::bad(format!("Invalid playback layout {key}")))?;
    Ok(number)
}
pub fn sanitize_artwork_diagnostics(report: &Value) -> Result<Value, ToolError> {
    let Some(raw) = report.get("artworkDiagnostics") else {
        return Ok(Value::Null);
    };
    let boolean = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic boolean"))
    };
    let scheme_key = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| {
                matches!(
                    *value,
                    "none" | "asset" | "http" | "https" | "data" | "blob" | "other"
                )
            })
            .map(str::to_owned)
            .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic scheme"))
    };
    let scheme = |value: &Value| scheme_key(value, "urlScheme");
    let optional_scheme = |value: &Value, key: &str| -> Result<Option<String>, ToolError> {
        value.get(key).map(|_| scheme_key(value, key)).transpose()
    };
    let optional_boolean = |value: &Value, key: &str| -> Result<Option<bool>, ToolError> {
        value
            .get(key)
            .map(|field| {
                field
                    .as_bool()
                    .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic boolean"))
            })
            .transpose()
    };
    let optional_enum =
        |value: &Value, key: &str, allowed: &[&str]| -> Result<Option<String>, ToolError> {
            value
                .get(key)
                .map(|field| {
                    field
                        .as_str()
                        .filter(|value| allowed.contains(value))
                        .map(str::to_owned)
                        .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic state"))
                })
                .transpose()
        };
    let raw_images = raw
        .get("images")
        .and_then(Value::as_array)
        .filter(|images| (2..=3).contains(&images.len()))
        .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic images"))?;
    let mut images = Vec::new();
    for (image, role) in raw_images.iter().zip(["footer", "details", "fullscreen"]) {
        if image.get("role").and_then(Value::as_str) != Some(role) {
            return Err(ToolError::bad("Invalid artwork diagnostic role"));
        }
        let mut sanitized = json!({"role":role,"present":boolean(image,"present")?,"complete":boolean(image,"complete")?,"naturalWidth":bounded_metric(image,"naturalWidth",32768.)?,"naturalHeight":bounded_metric(image,"naturalHeight",32768.)?,"urlScheme":scheme(image)?});
        for key in ["srcScheme", "currentSrcScheme"] {
            if let Some(value) = optional_scheme(image, key)? {
                sanitized[key] = json!(value);
            }
        }
        for key in ["srcMatchesExpected", "currentSrcMatchesExpected"] {
            if let Some(value) = optional_boolean(image, key)? {
                sanitized[key] = json!(value);
            }
        }
        if let Some(value) = optional_enum(
            image,
            "loadState",
            &["absent", "loading", "loaded", "failed"],
        )? {
            sanitized["loadState"] = json!(value);
        }
        images.push(sanitized);
    }
    let status = raw
        .get("probeStatus")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "not_local" | "loaded" | "failed" | "timeout"))
        .ok_or_else(|| ToolError::bad("Invalid artwork probe status"))?;
    let mut sanitized = json!({"urlScheme":scheme(raw)?,"blacklisted":boolean(raw,"blacklisted")?,"images":images,"probeStatus":status,"probeWidth":bounded_metric(raw,"probeWidth",32768.)?,"probeHeight":bounded_metric(raw,"probeHeight",32768.)?,"cspBlocked":boolean(raw,"cspBlocked")?});
    for key in ["probeSrcScheme", "probeCurrentSrcScheme"] {
        if let Some(value) = optional_scheme(raw, key)? {
            sanitized[key] = json!(value);
        }
    }
    for key in [
        "probeSrcMatchesExpected",
        "probeCurrentSrcMatchesExpected",
        "probeOnError",
    ] {
        if let Some(value) = optional_boolean(raw, key)? {
            sanitized[key] = json!(value);
        }
    }
    Ok(sanitized)
}
pub fn sanitize_playback_layout(report: Value) -> Result<Value, ToolError> {
    let viewport = report
        .get("viewport")
        .ok_or_else(|| ToolError::bad("Missing playback layout viewport"))?;
    let viewport_width = bounded_metric(viewport, "width", 100_000.)?;
    let viewport_height = bounded_metric(viewport, "height", 100_000.)?;
    if viewport_width <= 0. || viewport_height <= 0. {
        return Err(ToolError::bad("Invalid playback layout viewport"));
    }
    let footer_height = bounded_metric(&report, "footerHeight", 2_000.)?;
    let raw = report
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::bad("Missing playback layout elements"))?;
    if raw.len() != PLAYBACK_LAYOUT_ROLES.len() {
        return Err(ToolError::bad("Invalid playback layout element set"));
    }
    let mut elements = Vec::with_capacity(raw.len());
    let mut seen = std::collections::HashSet::new();
    for item in raw {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| PLAYBACK_LAYOUT_ROLES.contains(role))
            .ok_or_else(|| ToolError::bad("Invalid playback layout role"))?;
        if !seen.insert(role) {
            return Err(ToolError::bad("Duplicate playback layout role"));
        }
        let present = item
            .get("present")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid playback layout presence"))?;
        let visible = item
            .get("visible")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid playback layout visibility"))?;
        let x = item
            .get("x")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.abs() <= 100_000.)
            .ok_or_else(|| ToolError::bad("Invalid playback layout x"))?;
        let y = item
            .get("y")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.abs() <= 100_000.)
            .ok_or_else(|| ToolError::bad("Invalid playback layout y"))?;
        let width = bounded_metric(item, "width", 100_000.)?;
        let height = bounded_metric(item, "height", 100_000.)?;
        let client_width = bounded_metric(item, "clientWidth", 100_000.)?;
        let scroll_width = bounded_metric(item, "scrollWidth", 100_000.)?;
        if !present
            && (visible
                || x != 0.
                || y != 0.
                || width != 0.
                || height != 0.
                || client_width != 0.
                || scroll_width != 0.)
        {
            return Err(ToolError::bad("Absent playback layout role has geometry"));
        }
        let in_viewport = present
            && visible
            && x < viewport_width
            && y < viewport_height
            && x + width > 0.
            && y + height > 0.;
        elements.push(json!({"role":role,"present":present,"visible":visible,"inViewport":in_viewport,"x":x,"y":y,"width":width,"height":height,"clientWidth":client_width,"scrollWidth":scroll_width}));
    }
    if seen.len() != PLAYBACK_LAYOUT_ROLES.len() {
        return Err(ToolError::bad("Incomplete playback layout element set"));
    }
    let geometry = |role: &str| -> Option<(f64, f64, f64, f64, bool, bool, f64, f64)> {
        elements
            .iter()
            .find(|element| element["role"] == role)
            .map(|element| {
                (
                    element["x"].as_f64().unwrap_or(0.),
                    element["y"].as_f64().unwrap_or(0.),
                    element["width"].as_f64().unwrap_or(0.),
                    element["height"].as_f64().unwrap_or(0.),
                    element["present"].as_bool().unwrap_or(false),
                    element["visible"].as_bool().unwrap_or(false),
                    element["clientWidth"].as_f64().unwrap_or(0.),
                    element["scrollWidth"].as_f64().unwrap_or(0.),
                )
            })
    };
    let visible_geometry = |role: &str| {
        let value = geometry(role)?;
        if !matches!(role, "expanded_artwork" | "expanded_cards") {
            return Some(value);
        }
        let (px, py, pw, ph, pp, pv, _, _) = geometry("expanded_player")?;
        let (x, y, w, h, present, visible, client, scroll) = value;
        let left = x.max(px);
        let top = y.max(py);
        let width = (x + w).min(px + pw) - left;
        let height = (y + h).min(py + ph) - top;
        Some((
            left,
            top,
            width.max(0.),
            height.max(0.),
            present,
            visible && pp && pv && width > 0. && height > 0.,
            client,
            scroll,
        ))
    };
    let mut findings = Vec::new();
    for role in REQUIRED_PLAYBACK_LAYOUT_ROLES {
        match geometry(role) {
            Some((_, _, _, _, false, _, _, _)) | None => {
                findings.push(json!({"code":"missing_required_role","roles":[role]}))
            }
            Some((_, _, _, _, true, false, _, _)) => {
                findings.push(json!({"code":"hidden_required_role","roles":[role]}))
            }
            _ => {}
        }
    }
    if let Some((x, y, width, height, true, true, client, scroll)) = geometry("expanded_player") {
        if x < -1.
            || y < -1.
            || x + width > viewport_width + 1.
            || y + height > viewport_height + 1.
            || scroll > client + 1.
        {
            findings.push(json!({"code":"expanded_player_overflow","roles":["expanded_player"]}));
        }
        if let Some((_, footer_y, _, _, true, true, _, _)) = geometry("footer") {
            if y + height > footer_y + 1. {
                findings.push(json!({"code":"expanded_player_footer_overlap","roles":["expanded_player","footer"]}));
            }
        }
        if !geometry("expanded_close").is_some_and(|(cx, cy, cw, ch, present, visible, _, _)| {
            let within = |left: f64, top: f64, w: f64, h: f64| {
                cx >= left - 1.
                    && cy >= top - 1.
                    && cx + cw <= left + w + 1.
                    && cy + ch <= top + h + 1.
            };
            present
                && visible
                && (within(x, y, width, height)
                    || geometry("footer").is_some_and(|(fx, fy, fw, fh, fp, fv, _, _)| {
                        fp && fv && within(fx, fy, fw, fh)
                    }))
        }) {
            findings.push(json!({"code":"expanded_player_close_unreachable","roles":["expanded_player","expanded_close"]}));
        }
    }
    let queue_panel_visible = geometry("queue_panel").is_some_and(|g| g.4 && g.5);
    let queue_header_visible = geometry("queue_header").is_some_and(|g| g.4 && g.5);
    if queue_panel_visible {
        if !queue_header_visible {
            findings
                .push(json!({"code":"hidden_queue_header","roles":["queue_panel","queue_header"]}));
        }
        if !geometry("panel_close").is_some_and(|g| g.4 && g.5) {
            findings
                .push(json!({"code":"hidden_panel_close","roles":["queue_panel","panel_close"]}));
        }
    }
    if queue_header_visible && !geometry("queue_title").is_some_and(|g| g.4 && g.5) {
        findings.push(json!({"code":"hidden_queue_title","roles":["queue_header","queue_title"]}));
    }
    if queue_header_visible {
        for child in ["queue_title", "identify", "queue_close"] {
            let Some((cx, cy, cw, ch, child_present, child_visible, _, _)) = geometry(child) else {
                continue;
            };
            if !child_present || !child_visible {
                continue;
            }
            let (hx, hy, hw, hh, _, _, _, _) = geometry("queue_header").unwrap();
            if cx < hx || cy < hy || cx + cw > hx + hw || cy + ch > hy + hh {
                findings
                    .push(json!({"code":"queue_header_clipping","roles":["queue_header",child]}));
            }
        }
    }
    for role in PLAYBACK_LAYOUT_ROLES {
        let Some((x, y, w, h, present, visible, client, scroll)) = visible_geometry(role) else {
            continue;
        };
        if !present || !visible {
            continue;
        }
        if x < 0. || y < 0. || x + w > viewport_width || y + h > viewport_height {
            findings.push(json!({"code":"out_of_viewport","roles":[role],"edges":{"left":x<0.,"top":y<0.,"right":x+w>viewport_width,"bottom":y+h>viewport_height}}));
        }
        if scroll > client + 1. {
            findings.push(json!({"code":"horizontal_overflow","roles":[role],"overflowPx":(scroll-client).round()}));
        }
    }
    for (i, a) in PLAYBACK_LAYOUT_ROLES.iter().enumerate() {
        if *a == "footer" {
            continue;
        }
        let Some((ax, ay, aw, ah, ap, av, _, _)) = visible_geometry(a) else {
            continue;
        };
        if !ap || !av {
            continue;
        }
        for b in PLAYBACK_LAYOUT_ROLES.iter().skip(i + 1) {
            if *b == "footer" {
                continue;
            }
            let Some((bx, by, bw, bh, bp, bv, _, _)) = visible_geometry(b) else {
                continue;
            };
            if !bp || !bv {
                continue;
            }
            let ix = (ax + aw).min(bx + bw) - ax.max(bx);
            let iy = (ay + ah).min(by + bh) - ay.max(by);
            let area = ix.max(0.) * iy.max(0.);
            // Suppress only known semantic containment: the footer wraps every zone,
            // and the quality indicator is part of the now-playing control.
            let queue_panel_child = |role: &str| {
                matches!(
                    role,
                    "queue_header" | "queue_title" | "identify" | "queue_close"
                )
            };
            let queue_header_child =
                |role: &str| matches!(role, "queue_title" | "identify" | "queue_close");
            let semantic_container_pair = *a == "footer"
                || *b == "footer"
                || (*a == "expanded_player" && b.starts_with("expanded_"))
                || (*b == "expanded_player" && a.starts_with("expanded_"))
                || (*a == "now_playing" && *b == "quality")
                || (*a == "quality" && *b == "now_playing")
                || (*a == "transport" && *b == "next_recording")
                || (*a == "right" && *b == "expanded_close")
                || (*b == "right" && *a == "expanded_close")
                || (*a == "queue_panel" && queue_panel_child(*b))
                || (*b == "queue_panel" && queue_panel_child(*a))
                || (*a == "queue_header" && queue_header_child(*b))
                || (*b == "queue_header" && queue_header_child(*a));
            if ix > 1. && iy > 1. && !semantic_container_pair {
                findings.push(json!({"code":"overlap","roles":[a,b],"areaPx":area.round()}));
            }
        }
    }
    let artwork_diagnostics = sanitize_artwork_diagnostics(&report)?;
    let track_lists = sanitize_track_list_counts(&report)?;
    let waveform_diagnostics = report
        .get("waveformDiagnostics")
        .map(sanitize_waveform_diagnostics)
        .transpose()?;
    let mut sanitized = json!({"schemaVersion":1,"viewport":{"width":viewport_width,"height":viewport_height},"footerHeight":footer_height,"elements":elements,"findings":findings,"trackListsCounts":track_lists,"artworkDiagnostics":artwork_diagnostics});
    if let Some(diagnostics) = waveform_diagnostics {
        sanitized["waveformDiagnostics"] = diagnostics;
    }
    if let Some(diagnostics) = report
        .get("liveBpmDiagnostics")
        .filter(|value| !value.is_null())
    {
        sanitized["liveBpmDiagnostics"] = sanitize_live_bpm_diagnostics(diagnostics)?;
    }
    Ok(sanitized)
}

pub fn sanitize_live_bpm_diagnostics(raw: &Value) -> Result<Value, ToolError> {
    if raw.get("engine").and_then(Value::as_str) != Some("native") {
        return Err(ToolError::bad("Invalid live BPM diagnostic engine"));
    }
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| {
            [
                "warming",
                "estimating",
                "insufficient",
                "unavailable",
                "unsupported",
                "waiting",
            ]
            .contains(status)
        })
        .ok_or_else(|| ToolError::bad("Invalid live BPM diagnostic status"))?;
    let mut result = json!({"engine":"native", "status":status});
    for key in ["generation", "seekSerial"] {
        result[key] = match raw.get(key) {
            None | Some(Value::Null) => Value::Null,
            Some(value) => json!(value
                .as_u64()
                .filter(|value| *value <= 9_007_199_254_740_991)
                .ok_or_else(|| ToolError::bad("Invalid live BPM diagnostic owner"))?),
        };
    }
    Ok(result)
}

#[cfg(test)]
#[test]
pub fn live_bpm_diagnostics_are_bounded_and_never_return_pcm_or_source_urls() {
    let raw = json!({"engine":"native", "generation":0, "seekSerial":2, "status":"warming",
        "samples":[0.5], "sourceUrl":"https://private.invalid/token"});
    let clean = sanitize_live_bpm_diagnostics(&raw).unwrap();
    assert_eq!(
        clean,
        json!({"engine":"native", "generation":0, "seekSerial":2, "status":"warming"})
    );
    for (key, value) in [
        ("engine", json!("webview")),
        ("status", json!("https://private.invalid/token")),
        ("generation", json!(-1)),
        ("seekSerial", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut invalid = raw.clone();
        invalid[key] = value;
        assert!(sanitize_live_bpm_diagnostics(&invalid).is_err());
    }
    assert_eq!(
        sanitize_live_bpm_diagnostics(&json!({"engine":"native", "status":"waiting"})).unwrap()
            ["generation"],
        Value::Null
    );
}

pub fn sanitize_waveform_diagnostics(raw: &Value) -> Result<Value, ToolError> {
    let boolean = |key: &str| -> Result<bool, ToolError> {
        raw.get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let bounded_count = |key: &str| -> Result<u64, ToolError> {
        raw.get(key)
            .and_then(Value::as_u64)
            .filter(|value| *value <= 4096)
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let optional_fraction = |key: &str| -> Result<f64, ToolError> {
        raw.get(key)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let nullable_string = |key: &str, allowed: &[&str]| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Null) => Ok(Value::Null),
            Some(Value::String(value)) if allowed.contains(&value.as_str()) => Ok(json!(value)),
            _ => Err(ToolError::bad(format!("Invalid waveform diagnostic {key}"))),
        }
    };
    let nullable_unit_float = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Null) => Ok(Value::Null),
            Some(Value::Number(value))
                if value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && (0.0..=1.0).contains(&n)) =>
            {
                Ok(value.clone().into())
            }
            _ => Err(ToolError::bad(format!("Invalid waveform diagnostic {key}"))),
        }
    };
    let bin_count = bounded_count("binCount")?;
    let populated_bins = bounded_count("populatedBins")?;
    if populated_bins > bin_count {
        return Err(ToolError::bad("Invalid waveform diagnostic coverage"));
    }
    let coverage = optional_fraction("coverageFraction")?;
    if (bin_count == 0 && coverage != 0.0)
        || (bin_count > 0
            && (coverage - populated_bins as f64 / bin_count as f64).abs() > 0.000_001)
    {
        return Err(ToolError::bad("Invalid waveform diagnostic coverage"));
    }
    let source = nullable_string(
        "source",
        &["observed-playback", "local-analysis", "stream-analysis"],
    )?;
    let route = nullable_string("route", &["native"])?;
    let reason_code = nullable_string(
        "reasonCode",
        &[
            "disabled",
            "no-playback-source",
            "unsupported-audio-route",
            "no-waveform-snapshot",
            "generation-mismatch",
            "track-mismatch",
            "duration-mismatch",
            "resource-binding-mismatch",
            "no-sampled-bins",
            "waveform-ready",
        ],
    )?;
    let analysis_state = nullable_string(
        "fullStreamAnalysisState",
        &[
            "idle",
            "starting",
            "queued",
            "running",
            "cancelling",
            "completed",
            "failed",
            "cancelled",
        ],
    )?;
    let volume = nullable_unit_float("mediaVolume")?;
    let graph_user_volume = nullable_unit_float("mediaGraphUserVolume")?;
    let mut result = json!({
        "enabled": boolean("enabled")?,
        "backgroundAnalysisEnabled": boolean("backgroundAnalysisEnabled")?,
        "fullStreamAnalysisEligible": boolean("fullStreamAnalysisEligible")?,
        "fullStreamAnalysisState": analysis_state,
        "reasonCode": reason_code,
        "snapshotPresent": boolean("snapshotPresent")?,
        "source": source,
        "complete": boolean("complete")?,
        "generationMatches": boolean("generationMatches")?,
        "trackMatches": boolean("trackMatches")?,
        "durationMatches": boolean("durationMatches")?,
        "displayBindingMatches": boolean("displayBindingMatches")?,
        "binCount": bin_count,
        "populatedBins": populated_bins,
        "coverageFraction": coverage,
        "route": route,
        "routeActive": boolean("routeActive")?,
        "analyserAttached": boolean("analyserAttached")?,
        "mediaGraphUserVolume": graph_user_volume,
        "mediaVolume": volume,
        "mediaMuted": match raw.get("mediaMuted") {
            Some(Value::Bool(value)) => json!(value),
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid waveform diagnostic mediaMuted")),
        },
    });
    if let Some(cache) = raw.get("observedCache") {
        let mut sanitized = serde_json::Map::new();
        for key in [
            "resourceAvailable",
            "bindingPrepared",
            "persistable",
            "trackMatches",
            "generationMatches",
        ] {
            let value = cache
                .get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad(format!("Invalid observed waveform cache {key}")))?;
            sanitized.insert(key.into(), json!(value));
        }
        let status = cache
            .get("resourceStatus")
            .and_then(Value::as_str)
            .filter(|status| ["ready", "unavailable", "waiting"].contains(status))
            .ok_or_else(|| ToolError::bad("Invalid observed waveform cache resourceStatus"))?;
        sanitized.insert("resourceStatus".into(), json!(status));
        for key in ["memoryEntries", "persistentEntries"] {
            let value = cache
                .get(key)
                .and_then(Value::as_u64)
                .filter(|count| *count <= 16)
                .ok_or_else(|| ToolError::bad(format!("Invalid observed waveform cache {key}")))?;
            sanitized.insert(key.into(), json!(value));
        }
        result["observedCache"] = Value::Object(sanitized);
    }
    Ok(result)
}

pub fn sanitize_webview_media_inspection(raw: Value) -> Result<Value, ToolError> {
    let media = raw
        .get("media")
        .and_then(Value::as_object)
        .ok_or_else(|| ToolError::bad("Missing WebView media sample"))?;
    if raw.get("engine").and_then(Value::as_str) != Some("webview")
        || raw.get("applicable").and_then(Value::as_bool) != Some(true)
    {
        return Err(ToolError::bad("Invalid WebView media sample engine"));
    }
    let nullable_string = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::String(value)) if value.len() <= 512 => Ok(json!(value)),
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media sample {key}"))),
        }
    };
    let nullable_u64 = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Number(value)) if value.as_u64().is_some() => {
                Ok(json!(value.as_u64().unwrap()))
            }
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media sample {key}"))),
        }
    };
    let current_index = raw
        .get("currentIndex")
        .and_then(Value::as_i64)
        .filter(|value| *value >= -1 && *value <= 1_000_000)
        .ok_or_else(|| ToolError::bad("Invalid media sample currentIndex"))?;
    let queue_total = raw
        .get("queueTotal")
        .and_then(Value::as_u64)
        .filter(|value| *value <= 1_000_000)
        .ok_or_else(|| ToolError::bad("Invalid media sample queueTotal"))?;
    let entry_id = match raw.get("entryId") {
        Some(Value::String(value)) if value.len() <= 256 => json!(value),
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media sample entryId")),
    };
    let queue_track_id = match raw.get("queueTrackId") {
        Some(Value::String(value)) if value.len() <= 512 => json!(value),
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media sample queueTrackId")),
    };
    let media_present = media
        .get("present")
        .and_then(Value::as_bool)
        .ok_or_else(|| ToolError::bad("Invalid media element presence"))?;
    let finite_or_null = |key: &str, max: f64| -> Result<Value, ToolError> {
        match media.get(key) {
            Some(Value::Number(value))
                if value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n >= 0. && n <= max) =>
            {
                Ok(json!(value.as_f64().unwrap()))
            }
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media element {key}"))),
        }
    };
    let boolean = |key: &str| {
        media
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad(format!("Invalid media element {key}")))
    };
    let nullable_boolean = |key: &str| -> Result<Value, ToolError> {
        match media.get(key) {
            Some(Value::Bool(value)) => Ok(json!(value)),
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media element {key}"))),
        }
    };
    let ready_state = finite_or_null("readyState", 4.)?;
    let network_state = finite_or_null("networkState", 3.)?;
    let error_code = match media.get("errorCode") {
        Some(Value::Number(value)) if value.as_u64().is_some_and(|n| n <= 4) => {
            json!(value.as_u64().unwrap())
        }
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media element errorCode")),
    };
    let current_time = finite_or_null("currentTime", 1.0e9)?;
    let duration = finite_or_null("duration", 1.0e9)?;
    let source_stable = media
        .get("sourceStable")
        .and_then(Value::as_bool)
        .ok_or_else(|| ToolError::bad("Invalid media element source stability"))?;
    if media_present && (current_time.is_null() || ready_state.is_null() || network_state.is_null())
    {
        return Err(ToolError::bad(
            "Present media element is missing a finite sample",
        ));
    }
    if media_present && (media.get("paused").and_then(Value::as_bool).is_none() || !source_stable) {
        return Err(ToolError::bad(
            "Present media element identity changed during inspection",
        ));
    }
    let diagnostics = match raw.get("diagnostics") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let object = value
                .as_object()
                .ok_or_else(|| ToolError::bad("Invalid media diagnostics"))?;
            let owner = object
                .get("owner")
                .and_then(Value::as_object)
                .ok_or_else(|| ToolError::bad("Invalid media diagnostic owner"))?;
            let events = object
                .get("events")
                .and_then(Value::as_array)
                .filter(|items| items.len() <= 64)
                .ok_or_else(|| ToolError::bad("Invalid media diagnostic events"))?;
            let owner_matches = owner.get("sessionId") == raw.get("sessionId")
                && owner.get("sourceGeneration") == raw.get("sourceGeneration")
                && owner.get("entryId") == raw.get("entryId")
                && owner.get("seekSerial") == raw.get("seekSerial");
            if !owner_matches {
                return Err(ToolError::bad("Stale media diagnostic owner"));
            }
            let allowed = [
                "play",
                "playing",
                "waiting",
                "stalled",
                "canplay",
                "canplaythrough",
                "loadedmetadata",
                "durationchange",
                "seeking",
                "seeked",
                "watchdog-expired",
                "ended",
                "error",
            ];
            let nullable_small = |item: &Value, key: &str, max: u64| -> Result<Value, ToolError> {
                match item.get(key) {
                    Some(Value::Number(number)) if number.as_u64().is_some_and(|v| v <= max) => {
                        Ok(json!(number.as_u64().unwrap()))
                    }
                    Some(Value::Null) => Ok(Value::Null),
                    _ => Err(ToolError::bad("Invalid media diagnostic state")),
                }
            };
            let nullable_finite = |item: &Value, key: &str, max: f64| -> Result<Value, ToolError> {
                match item.get(key) {
                    Some(Value::Number(number))
                        if number
                            .as_f64()
                            .is_some_and(|v| v.is_finite() && v >= 0. && v <= max) =>
                    {
                        Ok(json!(number.as_f64().unwrap()))
                    }
                    Some(Value::Null) => Ok(Value::Null),
                    _ => Err(ToolError::bad("Invalid media diagnostic number")),
                }
            };
            let mut safe_events = Vec::with_capacity(events.len());
            for event in events {
                let kind = event
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|value| allowed.contains(value))
                    .ok_or_else(|| ToolError::bad("Invalid media diagnostic event type"))?;
                let paused = match event.get("paused") {
                    Some(Value::Bool(value)) => json!(value),
                    Some(Value::Null) => Value::Null,
                    _ => return Err(ToolError::bad("Invalid media diagnostic paused state")),
                };
                let ranges = event
                    .get("buffered")
                    .and_then(Value::as_array)
                    .filter(|items| items.len() <= 8)
                    .ok_or_else(|| ToolError::bad("Invalid media diagnostic buffered ranges"))?;
                let mut safe_ranges = Vec::with_capacity(ranges.len());
                for range in ranges {
                    let start = range
                        .get("start")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0. && *v <= 1.0e9)
                        .ok_or_else(|| ToolError::bad("Invalid media diagnostic range"))?;
                    let end = range
                        .get("end")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= start && *v <= 1.0e9)
                        .ok_or_else(|| ToolError::bad("Invalid media diagnostic range"))?;
                    safe_ranges.push(json!({"start":start,"end":end}));
                }
                safe_events.push(json!({"atMs":nullable_finite(event,"atMs",1.0e12)?,"type":kind,"readyState":nullable_small(event,"readyState",4)?,"networkState":nullable_small(event,"networkState",3)?,"paused":paused,"currentTime":nullable_finite(event,"currentTime",1.0e9)?,"buffered":safe_ranges}));
            }
            let source_format = match object.get("sourceFormat") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let format = value
                        .as_object()
                        .ok_or_else(|| ToolError::bad("Invalid media source format"))?;
                    let safe_token = |key: &str,
                                      max_len: usize,
                                      allow: &dyn Fn(u8) -> bool|
                     -> Result<Value, ToolError> {
                        match format.get(key) {
                            Some(Value::String(text))
                                if !text.is_empty()
                                    && text.len() <= max_len
                                    && text.bytes().all(allow) =>
                            {
                                Ok(json!(text))
                            }
                            Some(Value::Null) => Ok(Value::Null),
                            _ => Err(ToolError::bad("Invalid media source format")),
                        }
                    };
                    let codec = safe_token("codec", 64, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-')
                    })?;
                    let mime_type = safe_token("mimeType", 96, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'+' | b'-')
                    })?;
                    if mime_type.as_str().is_some_and(|mime| {
                        mime.matches('/').count() != 1
                            || mime.starts_with('/')
                            || mime.ends_with('/')
                    }) {
                        return Err(ToolError::bad("Invalid media source format"));
                    }
                    let format_id = safe_token("formatId", 40, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')
                    })?;
                    let has_video = match format.get("hasVideo") {
                        Some(Value::Bool(v)) => json!(v),
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    let expected_length = match format.get("expectedContentLength") {
                        Some(Value::Number(number))
                            if number.as_u64().is_some_and(|v| v <= 17_179_869_184) =>
                        {
                            json!(number.as_u64().unwrap())
                        }
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    let stream_kind = match format.get("streamKind") {
                        Some(Value::String(v))
                            if v == "direct" || v == "hls" || v == "unavailable" =>
                        {
                            json!(v)
                        }
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    Some(
                        json!({"codec":codec,"mimeType":mime_type,"formatId":format_id,"hasVideo":has_video,"expectedContentLength":expected_length,"streamKind":stream_kind}),
                    )
                }
            };
            let mut safe = json!({"owner":{"sessionId":owner.get("sessionId").cloned().unwrap_or(Value::Null),"sourceGeneration":owner.get("sourceGeneration").cloned().unwrap_or(Value::Null),"entryId":owner.get("entryId").cloned().unwrap_or(Value::Null),"seekSerial":owner.get("seekSerial").cloned().unwrap_or(Value::Null)},"events":safe_events});
            if let Some(source_format) = source_format {
                safe["sourceFormat"] = source_format;
            }
            Some(safe)
        }
    };
    let mut output = json!({"engine":"webview","applicable":true,"trackId":nullable_string("trackId")?,"sessionId":nullable_string("sessionId")?,"sourceGeneration":nullable_u64("sourceGeneration")?,"seekSerial":nullable_u64("seekSerial")?,"currentIndex":current_index,"queueTotal":queue_total,"entryId":entry_id,"queueTrackId":queue_track_id,"previewKind":match raw.get("previewKind"){Some(Value::String(v)) if v.len()<=32=>json!(v),Some(Value::Null)=>Value::Null,_=>return Err(ToolError::bad("Invalid media sample previewKind"))},"media":{"present":media_present,"currentTime":current_time,"duration":duration,"paused":nullable_boolean("paused")?,"readyState":ready_state,"networkState":network_state,"errorCode":error_code,"sourcePresent":boolean("sourcePresent")?,"sourceStable":source_stable}});
    if let Some(startup) = burrata_providers::playback_diagnostics_context::project_webview(
        raw.get("startupDiagnostics"),
    ) {
        output["startupDiagnostics"] = startup;
    }
    // Optional fields preserve compatibility with older frontends while exposing
    // only bounded numeric playback ranges, never source URLs or headers.
    if let Some(value) = media.get("seeking") {
        if !value.is_boolean() && !value.is_null() {
            return Err(ToolError::bad("Invalid media element seeking"));
        }
        output["media"]["seeking"] = value.clone();
    }
    for key in ["buffered", "seekable"] {
        if let Some(value) = media.get(key) {
            let rows = value
                .as_array()
                .filter(|rows| rows.len() <= 8)
                .ok_or_else(|| ToolError::bad("Invalid media element ranges"))?;
            let mut safe = Vec::new();
            for row in rows {
                let pair = row
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| ToolError::bad("Invalid media element range"))?;
                let start = pair[0]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.)
                    .ok_or_else(|| ToolError::bad("Invalid media range start"))?;
                let end = pair[1]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= start && *n <= 1.0e9)
                    .ok_or_else(|| ToolError::bad("Invalid media range end"))?;
                safe.push(json!([start, end]));
            }
            output["media"][key] = json!(safe);
        }
    }
    if let Some(value) = media.get("volume") {
        match value {
            Value::Number(number)
                if number
                    .as_f64()
                    .is_some_and(|volume| volume.is_finite() && (0.0..=1.0).contains(&volume)) =>
            {
                output["media"]["volume"] = value.clone();
            }
            Value::Null => output["media"]["volume"] = Value::Null,
            _ => return Err(ToolError::bad("Invalid media element volume")),
        }
    }
    if let Some(value) = media.get("muted") {
        if !value.is_boolean() && !value.is_null() {
            return Err(ToolError::bad("Invalid media element muted state"));
        }
        output["media"]["muted"] = value.clone();
    }
    if let Some(value) = media.get("webAudioGainGraph") {
        let graph = value
            .as_object()
            .ok_or_else(|| ToolError::bad("Invalid Web Audio gain graph inspection"))?;
        let attached = graph
            .get("attached")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid Web Audio graph attachment state"))?;
        let gain_linear = match graph.get("gainLinear") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|gain| gain.is_finite() && (0.0..=2.0).contains(&gain)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio normalization gain")),
        };
        let user_volume_linear = match graph.get("userVolumeLinear") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|gain| gain.is_finite() && (0.0..=1.0).contains(&gain)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio user volume")),
        };
        let context_state = match graph.get("contextState") {
            Some(Value::String(state)) if state.len() <= 32 => json!(state),
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio context state")),
        };
        let context_time = match graph.get("contextTimeSeconds") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|time| time.is_finite() && (0.0..=1.0e9).contains(&time)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio context time")),
        };
        if !attached
            && (!gain_linear.is_null()
                || !user_volume_linear.is_null()
                || !context_state.is_null()
                || !context_time.is_null())
        {
            return Err(ToolError::bad(
                "Unattached Web Audio graph contains live state",
            ));
        }
        output["media"]["webAudioGainGraph"] = json!({
            "attached": attached,
            "gainLinear": gain_linear,
            "userVolumeLinear": user_volume_linear,
            "contextState": context_state,
            "contextTimeSeconds": context_time,
        });
    }
    if let Some(seek) = raw.get("seekCompletion").filter(|value| !value.is_null()) {
        let mut safe = serde_json::Map::new();
        for (key, maximum) in [
            ("target", 1.0e9),
            ("elapsedMs", 1.0e12),
            ("playbackRate", 32.0),
        ] {
            let value = match seek.get(key) {
                Some(Value::Number(value))
                    if value
                        .as_f64()
                        .is_some_and(|n| n.is_finite() && n >= 0. && n <= maximum) =>
                {
                    json!(value.as_f64().unwrap())
                }
                Some(Value::Null) => Value::Null,
                _ => return Err(ToolError::bad(format!("Invalid seek completion {key}"))),
            };
            safe.insert(key.into(), value);
        }
        for key in [
            "mediaPaused",
            "appPaused",
            "ownerCurrent",
            "hasError",
            "withinWindow",
        ] {
            let value = seek
                .get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad(format!("Invalid seek completion {key}")))?;
            safe.insert(key.into(), json!(value));
        }
        output["seekCompletion"] = Value::Object(safe);
    }
    if let Some(diagnostics) = diagnostics {
        output["diagnostics"] = diagnostics;
    }
    Ok(output)
}

pub fn webview_media_identity_matches(
    before: &Value,
    after: &Value,
    sample: &Value,
    before_entry: &Value,
    after_entry: &Value,
) -> bool {
    [
        "trackId",
        "sessionId",
        "sourceGeneration",
        "seekSerial",
        "currentIndex",
        "queueTotal",
    ]
    .iter()
    .all(|key| before[*key] == after[*key] && before[*key] == sample[*key])
        && before_entry == after_entry
        && sample["entryId"] == *before_entry
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueUiAction {
    Select {
        index: u16,
        modifier: QueueUiModifier,
    },
    Arrow {
        index: u16,
        direction: QueueUiDirection,
    },
    Drag {
        from: u16,
        to: u16,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueUiModifier {
    None,
    Ctrl,
    Shift,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueUiDirection {
    Up,
    Down,
}
pub fn parse_queue_ui_action(value: &Value) -> Result<QueueUiAction, ToolError> {
    let request: QueueUiAction = serde_json::from_value(value.clone())
        .map_err(|_| ToolError::bad("Invalid finite queue UI action"))?;
    let valid = match request {
        QueueUiAction::Select { index, .. } | QueueUiAction::Arrow { index, .. } => index < 200,
        QueueUiAction::Drag { from, to } => from < 200 && to < 200,
    };
    if !valid {
        return Err(ToolError::bad("Queue UI index exceeds bound"));
    }
    Ok(request)
}
pub fn queue_ui_profile_allowed(data: &std::path::Path) -> bool {
    let Ok(data) = data.canonicalize() else {
        return false;
    };
    let Some(profile) = data.parent().and_then(std::path::Path::parent) else {
        return false;
    };
    let name = profile
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !cfg!(target_os = "linux")
        || profile.parent() != Some(std::path::Path::new("/tmp"))
        || !name.starts_with("burrata-launch.")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || data != profile.join("data/org.burrata.discovery")
    {
        return false;
    }
    let marker = profile.join(".burrata-isolated-profile");
    std::fs::symlink_metadata(&marker).is_ok_and(|m| {
        m.file_type().is_file() && m.len() == b"burrata isolated memory run\n".len() as u64
    }) && std::fs::read(marker).is_ok_and(|b| b == b"burrata isolated memory run\n")
}
pub fn queue_ui_snapshot_valid(snapshot: &Value) -> bool {
    let ids = snapshot["queueEntryIds"].as_array();
    snapshot["engine"] == "native"
        && snapshot["status"] == "paused"
        && snapshot["paused"] == true
        && snapshot["generation"].as_u64().is_some()
        && snapshot["queueRevision"].as_u64().is_some()
        && snapshot["entryId"].as_str().is_some()
        && snapshot["currentIndex"]
            .as_u64()
            .zip(ids)
            .is_some_and(|(index, ids)| ids.get(index as usize) == Some(&snapshot["entryId"]))
        && ids.is_some_and(|ids| {
            !ids.is_empty()
                && ids.len() <= 200
                && snapshot["queueTotal"].as_u64() == Some(ids.len() as u64)
                && ids
                    .iter()
                    .all(|id| id.as_str().is_some_and(|id| !id.is_empty()))
                && ids.iter().enumerate().all(|(i, id)| !ids[..i].contains(id))
        })
}
pub fn sanitize_queue_ui_result(value: Value) -> Result<Value, ToolError> {
    let object = value
        .as_object()
        .filter(|o| o.len() == 12)
        .ok_or_else(|| ToolError::bad("Invalid queue UI result"))?;
    let expected = [
        "protocolVersion",
        "action",
        "dispatched",
        "syntheticEvents",
        "trustedGesture",
        "movePending",
        "selectedIndices",
        "focusedIndex",
        "rowCount",
        "errorCode",
        "acknowledgedMoves",
        "mutationState",
    ];
    if object.keys().any(|key| !expected.contains(&key.as_str()))
        || value["protocolVersion"] != 1
        || value["syntheticEvents"] != true
        || value["trustedGesture"] != false
        || !matches!(value["action"].as_str(), Some("select" | "arrow" | "drag"))
        || value["dispatched"].as_bool().is_none()
        || value["movePending"].as_bool().is_none()
    {
        return Err(ToolError::bad("Invalid queue UI flags"));
    }
    let rows = value["rowCount"]
        .as_u64()
        .filter(|n| *n <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue UI count"))?;
    let indices = value["selectedIndices"]
        .as_array()
        .filter(|v| v.len() <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue selection"))?;
    if indices.iter().any(|i| i.as_u64().is_none_or(|i| i >= rows))
        || indices
            .windows(2)
            .any(|pair| pair[0].as_u64() >= pair[1].as_u64())
        || (!value["focusedIndex"].is_null()
            && value["focusedIndex"].as_u64().is_none_or(|i| i >= rows))
        || (!value["errorCode"].is_null()
            && !matches!(
                value["errorCode"].as_str(),
                Some(
                    "invalid_request"
                        | "unavailable"
                        | "stale"
                        | "busy"
                        | "unsupported_drag"
                        | "cancelled"
                        | "timeout"
                        | "move_failed"
                )
            ))
    {
        return Err(ToolError::bad("Invalid queue UI bounds"));
    }
    let moves = value["acknowledgedMoves"]
        .as_array()
        .filter(|m| m.len() <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue move acknowledgements"))?;
    if moves.iter().any(|m| {
        m.as_object()
            .is_none_or(|o| o.len() != 2 || !o.contains_key("from") || !o.contains_key("to"))
            || m["from"].as_u64().is_none_or(|n| n >= rows)
            || m["to"].as_u64().is_none_or(|n| n >= rows)
    }) || !matches!(
        value["mutationState"].as_str(),
        Some("unchanged" | "completed" | "partial_or_unknown")
    ) || (value["mutationState"] == "unchanged" && !moves.is_empty())
        || (value["mutationState"] == "completed" && moves.is_empty())
        || (value["action"] == "select" && !moves.is_empty())
        || (value["mutationState"] == "partial_or_unknown" && value["errorCode"].is_null())
    {
        return Err(ToolError::bad("Invalid queue mutation state"));
    }
    if value["errorCode"].is_null()
        && (value["dispatched"] != true
            || value["movePending"] != false
            || value["mutationState"] == "partial_or_unknown")
    {
        return Err(ToolError::bad("Incomplete queue UI acknowledgement"));
    }
    Ok(value)
}
pub struct PendingQueueUiGuard<'a> {
    pub bridge: &'a PageBridge,
    pub events: &'a dyn EventSink,
    pub id: String,
}
impl Drop for PendingQueueUiGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.bridge.pending.lock() {
            map.remove(&self.id);
        }
        if let Ok(mut active) = self.bridge.queue_ui_active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        let _ = try_emit(
            self.events,
            "automation-queue-ui-cancelled",
            json!({"requestId":self.id}),
        );
    }
}
