//! Raw binding to the pinned LibKeyFinder C ABI wrapper built by `build.rs`.
//! Linking is static; no analyzer executable is installed on the user's system.

unsafe extern "C" {
    fn burrata_keyfinder_analyze(
        samples: *const f32,
        sample_count: usize,
        sample_rate: u32,
        profile_fit: *mut f64,
        profile_margin: *mut f64,
    ) -> i32;
}

/// Returns `(key_code, profile_fit, profile_margin)` for mono samples.
pub fn analyze(samples: &[f32], sample_rate: u32) -> (i32, f64, f64) {
    let (mut profile_fit, mut profile_margin) = (0.0, 0.0);
    // SAFETY: the pointer/length pair describes a live slice and the out
    // pointers reference initialized locals.
    let value = unsafe {
        burrata_keyfinder_analyze(
            samples.as_ptr(),
            samples.len(),
            sample_rate,
            &mut profile_fit,
            &mut profile_margin,
        )
    };
    (value, profile_fit, profile_margin)
}
