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
  // ---- the download folder the user chose with the system picker (a persisted tree grant) ----

  private fun settingsFile(context: Context) = File(context.applicationContext.filesDir, "export-tree.json")

  @JvmStatic
  fun saveExportFolder(context: Context, uri: String, label: String) {
    settingsFile(context).writeText(org.json.JSONObject().put("uri", uri).put("label", label).toString())
  }

  @JvmStatic
  fun clearExportFolder(context: Context) {
    val saved = readExportFolder(context)
    settingsFile(context).delete()
    if (saved != null) try {
      context.applicationContext.contentResolver.releasePersistableUriPermission(
        android.net.Uri.parse(saved.first),
        android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION or android.content.Intent.FLAG_GRANT_WRITE_URI_PERMISSION
      )
    } catch (_: Exception) {}
  }

  private fun readExportFolder(context: Context): Pair<String, String>? = try {
    val o = org.json.JSONObject(settingsFile(context).readText())
    Pair(o.getString("uri"), o.getString("label"))
  } catch (_: Exception) { null }

  /** Label of the chosen folder; "" when none, or when the grant was lost (the user must choose again). */
  @JvmStatic
  fun exportFolderLabel(context: Context): String {
    val saved = readExportFolder(context) ?: return ""
    val held = context.applicationContext.contentResolver.persistedUriPermissions.any {
      it.uri.toString() == saved.first && it.isWritePermission
    }
    return if (held) saved.second else ""
  }

  /** "primary:Download/Burrata" -> "Download/Burrata"; another volume keeps its id: "1A2B-3C4D:Music" -> "SD card · Music". */
  @JvmStatic
  fun folderLabel(tree: android.net.Uri): String {
    val id = try { android.provider.DocumentsContract.getTreeDocumentId(tree) } catch (_: Exception) { return "Chosen folder" }
    val volume = id.substringBefore(':')
    val rest = id.substringAfter(':', "")
    return when {
      volume == "primary" -> rest.ifEmpty { "Phone storage" }
      rest.isEmpty() -> "SD card"
      else -> "SD card · $rest"
    }
  }

  private fun ensureDir(resolver: android.content.ContentResolver, tree: android.net.Uri, parentId: String, name: String): String {
    val parent = android.provider.DocumentsContract.buildDocumentUriUsingTree(tree, parentId)
    val children = android.provider.DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId)
    resolver.query(children, arrayOf(android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID, android.provider.DocumentsContract.Document.COLUMN_DISPLAY_NAME, android.provider.DocumentsContract.Document.COLUMN_MIME_TYPE), null, null, null)?.use {
      while (it.moveToNext()) if (it.getString(1) == name && it.getString(2) == android.provider.DocumentsContract.Document.MIME_TYPE_DIR) return it.getString(0)
    }
    val made = android.provider.DocumentsContract.createDocument(resolver, parent, android.provider.DocumentsContract.Document.MIME_TYPE_DIR, name)
      ?: throw IllegalStateException("cannot create folder $name")
    return android.provider.DocumentsContract.getDocumentId(made)
  }

  /** Copy `src` into the chosen tree under `relativeDir`, verify by size and hash, return the document URI. */
  @JvmStatic
  fun exportToTree(context: Context, src: String, relativeDir: String, name: String, mime: String): String {
    val app = context.applicationContext
    val saved = readExportFolder(app) ?: return "ERR: no folder chosen"
    if (exportFolderLabel(app).isEmpty()) return "ERR: access to the chosen folder was lost; choose it again"
    val source = File(src)
    if (!source.isFile) return "ERR: source missing"
    return try {
      val resolver = app.contentResolver
      val tree = android.net.Uri.parse(saved.first)
      var parent = android.provider.DocumentsContract.getTreeDocumentId(tree)
      for (part in relativeDir.split('/').filter { it.isNotEmpty() }.map { safe(it) }) parent = ensureDir(resolver, tree, parent, part)
      val parentUri = android.provider.DocumentsContract.buildDocumentUriUsingTree(tree, parent)
      val doc = android.provider.DocumentsContract.createDocument(resolver, parentUri, mime, safe(name)) ?: return "ERR: cannot create file"
      try {
        resolver.openOutputStream(doc, "w")!!.use { out -> source.inputStream().use { it.copyTo(out) } }
        val digest = MessageDigest.getInstance("SHA-256")
        resolver.openInputStream(doc)!!.use { input ->
          val buffer = ByteArray(64 * 1024)
          while (true) { val n = input.read(buffer); if (n < 0) break; digest.update(buffer, 0, n) }
        }
        if (digest.digest().joinToString("") { "%02x".format(it) } != sha256(source)) {
          android.provider.DocumentsContract.deleteDocument(resolver, doc)
          return "ERR: verification failed"
        }
      } catch (e: Exception) {
        try { android.provider.DocumentsContract.deleteDocument(resolver, doc) } catch (_: Exception) {}
        return "ERR: ${e.message}"
      }
      doc.toString()
    } catch (e: Exception) { "ERR: ${e.message}" }
  }

  /** Delete a document in the chosen tree by its URI. "ok" or "ERR: ...". */
  @JvmStatic
  fun deleteDocument(context: Context, uri: String): String = try {
    if (android.provider.DocumentsContract.deleteDocument(context.applicationContext.contentResolver, android.net.Uri.parse(uri))) "ok" else "ERR: not found"
  } catch (e: java.io.FileNotFoundException) { "ERR: not found" } catch (e: Exception) { "ERR: ${e.message}" }

  /** Where exports go right now: "saf" when a folder was chosen (and still granted), else "mediastore". */
  @JvmStatic
  fun target(context: Context): String = if (exportFolderLabel(context).isNotEmpty()) "saf" else "mediastore"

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
