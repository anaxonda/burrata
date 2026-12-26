//! Calls the Kotlin `StorageExport` object over JNI to move finished downloads into `Download/Burrata`
//! (MediaStore). Only meaningful on Android; elsewhere the exporter reports that it is unavailable.

use burrata_service::storage_export::{Exported, StorageExporter};
use std::path::Path;

pub struct MediaStoreExporter;

#[cfg(target_os = "android")]
fn call(method: &str, sig: &str, args: &[&str]) -> Result<String, String> {
    call_class("org.burrata.discovery.StorageExport", method, sig, args)
}

#[cfg(target_os = "android")]
pub(crate) fn call_class(class_name: &str, method: &str, sig: &str, args: &[&str]) -> Result<String, String> {
    use jni::objects::{JObject, JString, JValue};
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let loader = env
        .call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(|v| v.l())
        .map_err(|e| e.to_string())?;
    let name = env.new_string(class_name).map_err(|e| e.to_string())?;
    let class = env
        .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])
        .and_then(|v| v.l())
        .map_err(|e| e.to_string())?;
    let class = jni::objects::JClass::from(class);
    let strings: Vec<JString> = args
        .iter()
        .map(|a| env.new_string(a).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let mut values: Vec<JValue> = vec![JValue::Object(&context)];
    values.extend(strings.iter().map(|s| JValue::Object(s)));
    let out = env
        .call_static_method(&class, method, sig, &values)
        .and_then(|v| v.l())
        .map_err(|e| {
            let _ = env.exception_clear();
            e.to_string()
        })?;
    let text: String = env.get_string(&JString::from(out)).map_err(|e| e.to_string())?.into();
    Ok(text)
}

#[cfg(not(target_os = "android"))]
fn call(_: &str, _: &str, _: &[&str]) -> Result<String, String> {
    Err("shared storage export needs Android".into())
}

impl StorageExporter for MediaStoreExporter {
    fn handles(&self, kind: &str) -> bool {
        matches!(kind, "mediastore" | "saf")
    }

    fn export(&self, source: &Path, relative_dir: &str, name: &str, mime: &str) -> Result<Exported, String> {
        let sig = "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
        let target = call("target", "(Landroid/content/Context;)Ljava/lang/String;", &[])?;
        crate::log_line(&format!("export ({target}) {} -> {relative_dir}/{name}", source.display()));
        let args = [&*source.to_string_lossy(), relative_dir, name, mime];
        let out = if target == "saf" {
            call("exportToTree", sig, &args)?
        } else {
            call("export", sig, &args)?
        };
        crate::log_line(&format!("export result: {out}"));
        if let Some(reason) = out.strip_prefix("ERR: ") {
            return Err(reason.to_string());
        }
        let folder = if target == "saf" {
            call("exportFolderLabel", "(Landroid/content/Context;)Ljava/lang/String;", &[])?
        } else {
            "Download/Burrata".to_string()
        };
        let label = if relative_dir.is_empty() { folder } else { format!("{folder}/{relative_dir}") };
        if target == "saf" {
            // A copy in the chosen folder: the library keeps its own file.
            Ok(Exported { kind: "saf".into(), path: source.to_string_lossy().into_owned(), locator: out, label })
        } else {
            Ok(Exported { kind: "mediastore".into(), locator: out.clone(), path: out, label })
        }
    }

    fn delete(&self, kind: &str, path: &str, locator: &str) -> Result<(), String> {
        let out = if kind == "saf" {
            call("deleteDocument", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[locator])?
        } else {
            call("delete", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[path])?
        };
        match out.strip_prefix("ERR: ") {
            // Already gone is fine.
            Some("not found") | None => Ok(()),
            Some(reason) => Err(reason.to_string()),
        }
    }
}

/// Granted library folders (Storage Access Framework), listed through the Kotlin `SafLibrary` object.
pub struct SafLibraryBridge;

#[cfg(target_os = "android")]
fn saf(method: &str, sig: &str, args: &[&str]) -> Result<String, String> {
    call_class("org.burrata.discovery.SafLibrary", method, sig, args)
}

#[cfg(not(target_os = "android"))]
fn saf(_: &str, _: &str, _: &[&str]) -> Result<String, String> {
    Err("not available on this platform".into())
}

impl burrata_service::saf_library::SafLibraryHost for SafLibraryBridge {
    fn folders(&self) -> Result<Vec<burrata_service::saf_library::SafFolder>, String> {
        let text = saf("folders", "(Landroid/content/Context;)Ljava/lang/String;", &[])?;
        Ok(text
            .lines()
            .filter_map(|line| {
                let (id, label) = line.split_once('\t')?;
                Some(burrata_service::saf_library::SafFolder { id: id.into(), label: label.into() })
            })
            .collect())
    }

    fn scan(&self, folder_id: &str) -> Result<Vec<burrata_service::saf_library::SafAudio>, String> {
        let text = saf("scan", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[folder_id])?;
        if let Some(reason) = text.strip_prefix("ERR: ") {
            return Err(reason.to_string());
        }
        Ok(burrata_service::saf_library::parse_listing(&text))
    }

    fn remove(&self, folder_id: &str) -> Result<(), String> {
        saf("remove", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[folder_id]).map(|_| ())
    }

    fn delete(&self, locator: &str) -> Result<(), String> {
        let out = saf("deleteDocument", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[locator])?;
        match out.strip_prefix("ERR: ") {
            Some(reason) => Err(reason.to_string()),
            None => Ok(()),
        }
    }

    fn digests(&self, folder_id: &str, relative_paths: &[String]) -> Vec<Result<Option<String>, String>> {
        let out = saf(
            "fileDigests",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[folder_id, &relative_paths.join("\n")],
        );
        match out {
            Err(error) => vec![Err(error); relative_paths.len()],
            Ok(text) => text
                .lines()
                .map(|line| match line.strip_prefix("ERR: ") {
                    Some(reason) => Err(reason.to_string()),
                    None => Ok((line != "NONE").then(|| line.to_string())),
                })
                .collect(),
        }
    }

    fn write(
        &self,
        folder_id: &str,
        relative_path: &str,
        source: &std::path::Path,
        expected: Option<&str>,
    ) -> Result<Option<String>, String> {
        let source = source.to_string_lossy();
        let out = saf(
            "writeFile",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[folder_id, relative_path, &source, expected.unwrap_or("")],
        )?;
        match out.strip_prefix("ERR: ") {
            Some(reason) => Err(reason.to_string()),
            None => Ok((out != "CONFLICT").then_some(out)),
        }
    }

    fn open(&self, locator: &str) -> Result<std::fs::File, String> {
        let out = saf("openFd", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;", &[locator])?;
        if let Some(reason) = out.strip_prefix("ERR: ") {
            return Err(reason.to_string());
        }
        let fd: i32 = out.trim().parse().map_err(|_| "bad descriptor".to_string())?;
        #[cfg(unix)]
        {
            use std::os::fd::FromRawFd;
            // The Kotlin side detached the descriptor: this file owns it and closes it on drop.
            Ok(unsafe { std::fs::File::from_raw_fd(fd) })
        }
        #[cfg(not(unix))]
        {
            let _ = fd;
            Err("not available on this platform".into())
        }
    }

    fn open_sibling(&self, locator: &str, names: &[&str]) -> Result<Option<std::fs::File>, String> {
        let joined = names.join("\t");
        let out = saf(
            "openSiblingFd",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[locator, &joined],
        )?;
        if out == "NONE" {
            return Ok(None);
        }
        if let Some(reason) = out.strip_prefix("ERR: ") {
            return Err(reason.to_string());
        }
        let fd: i32 = out.trim().parse().map_err(|_| "bad descriptor".to_string())?;
        #[cfg(unix)]
        {
            use std::os::fd::FromRawFd;
            // The Kotlin side detached the descriptor: this file owns it and closes it on drop.
            Ok(Some(unsafe { std::fs::File::from_raw_fd(fd) }))
        }
        #[cfg(not(unix))]
        {
            let _ = fd;
            Err("not available on this platform".into())
        }
    }
}
