package org.burrata.discovery

import android.content.ContentValues
import android.content.Context
import android.os.Build
import android.provider.MediaStore
import java.io.File
import java.security.MessageDigest

/**
 * Moves finished downloads into the phone's public Download/Burrata folder through MediaStore (no storage
 * permission needed on Android 10+). Called from the Rust daemon over JNI; every method returns a plain string:
 * the resulting path on success, or "ERR: reason".
 */
object StorageExport {
  private fun sha256(file: File): String {
    val digest = MessageDigest.getInstance("SHA-256")
    file.inputStream().use { input ->
      val buffer = ByteArray(64 * 1024)
      while (true) { val n = input.read(buffer); if (n < 0) break; digest.update(buffer, 0, n) }
    }
    return digest.digest().joinToString("") { "%02x".format(it) }
  }

  private fun safe(part: String): String = part.replace(Regex("[\\\\/:*?\"<>|\\u0000]"), "_").trim().trim('.').ifEmpty { "_" }

  /** Copy `src` to Download/Burrata/`relativeDir`/`name`, verify it by hash, and return its absolute path. */
  @JvmStatic
  fun export(context: Context, src: String, relativeDir: String, name: String, mime: String): String {
    if (Build.VERSION.SDK_INT < 29) return "ERR: needs Android 10"
    val source = File(src)
    if (!source.isFile) return "ERR: source missing"
    val dir = relativeDir.split('/').filter { it.isNotEmpty() }.joinToString("/") { safe(it) }
    val relative = "Download/Burrata/" + dir + (if (dir.isEmpty()) "" else "/")
    val resolver = context.contentResolver
    return try {
      val existing = find(context, relative, safe(name))
      if (existing != null && File(existing).isFile && File(existing).length() == source.length() && sha256(File(existing)) == sha256(source)) return existing
      val values = ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, safe(name))
        put(MediaStore.MediaColumns.MIME_TYPE, mime)
        put(MediaStore.MediaColumns.RELATIVE_PATH, relative)
        put(MediaStore.MediaColumns.IS_PENDING, 1)
      }
      val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return "ERR: insert refused"
      try {
        resolver.openOutputStream(uri, "w")!!.use { out -> source.inputStream().use { it.copyTo(out) } }
        val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
        resolver.update(uri, done, null, null)
      } catch (e: Exception) {
        resolver.delete(uri, null, null)
        return "ERR: ${e.message}"
      }
      val path = find(context, relative, safe(name)) ?: return "ERR: exported file not found"
      val copy = File(path)
      if (!copy.isFile || copy.length() != source.length() || sha256(copy) != sha256(source)) {
        delete(context, path)
        return "ERR: verification failed"
      }
      path
    } catch (e: Exception) {
      "ERR: ${e.message}"
    }
  }

  private fun find(context: Context, relative: String, displayName: String): String? {
    val projection = arrayOf(MediaStore.MediaColumns.DATA)
    context.contentResolver.query(
      MediaStore.Downloads.EXTERNAL_CONTENT_URI, projection,
      "${MediaStore.MediaColumns.RELATIVE_PATH}=? AND ${MediaStore.MediaColumns.DISPLAY_NAME}=?",
      arrayOf(relative, displayName), null,
    )?.use { if (it.moveToFirst()) return it.getString(0) }
    return null
  }

  /** Remove an exported file (and its MediaStore row). "ok" or "ERR: …". */
  @JvmStatic
  fun delete(context: Context, path: String): String {
    return try {
      val removed = context.contentResolver.delete(
        MediaStore.Downloads.EXTERNAL_CONTENT_URI, "${MediaStore.MediaColumns.DATA}=?", arrayOf(path),
      )
      if (removed > 0) "ok" else if (File(path).delete()) "ok" else "ERR: not found"
    } catch (e: Exception) { "ERR: ${e.message}" }
  }
}
