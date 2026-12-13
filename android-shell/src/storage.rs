//! Calls the Kotlin `StorageExport` object over JNI to move finished downloads into `Download/Burrata`
//! (MediaStore). Only meaningful on Android; elsewhere the exporter reports that it is unavailable.

use burrata_service::storage_export::{Exported, StorageExporter};
use std::path::Path;

pub struct MediaStoreExporter;

#[cfg(target_os = "android")]
fn call(method: &str, sig: &str, args: &[&str]) -> Result<String, String> {
    use jni::objects::{JObject, JString, JValue};
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let loader = env
        .call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(|v| v.l())
        .map_err(|e| e.to_string())?;
    let name = env.new_string("org.burrata.discovery.StorageExport").map_err(|e| e.to_string())?;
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
