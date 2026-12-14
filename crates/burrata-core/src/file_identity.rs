//! Pure file-identity helpers shared by the store and the app.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// SHA-256 of a file, lowercase hex.
pub fn hash_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    hash_reader(&mut file)
}

/// SHA-256 of everything a reader yields, lowercase hex.
pub fn hash_reader(file: &mut impl Read) -> Result<String, String> {
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// Return the canonical library extension for a probed audio codec.
pub fn published_audio_extension(codec: &str, source_path: &Path) -> Result<&'static str, String> {
    match codec {
        "mp3" => Ok("mp3"),
        "aac" | "alac" => Ok("m4a"),
        "flac" => Ok("flac"),
        "opus" => Ok("opus"),
        "vorbis" => Ok("ogg"),
        value if value.starts_with("pcm_") => {
            if value.ends_with("be")
                || source_path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        matches!(extension.to_ascii_lowercase().as_str(), "aif" | "aiff")
                    })
            {
                Ok("aiff")
            } else {
                Ok("wav")
            }
        }
        _ => Err(format!("Unsupported tagging codec: {codec}")),
    }
}

pub fn is_supported_import_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "aiff" | "wma"
            )
        })
}
