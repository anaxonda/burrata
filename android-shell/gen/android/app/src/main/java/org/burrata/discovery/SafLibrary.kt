package org.burrata.discovery

import android.content.Context
import android.provider.DocumentsContract
import java.io.File

/**
 * Music folders granted through the system folder picker (Storage Access Framework). Only a persisted tree
 * grant is kept: no path to the folder is ever read or stored, files are opened through their document URIs.
 */
object SafLibrary {
  private const val MAX_FILES = 100_000
  private val AUDIO_EXT = setOf("mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "aiff", "aif", "wma", "alac", "ape", "wv")

  private fun file(context: Context) = File(context.applicationContext.filesDir, "saf-library.json")

  private fun read(context: Context): org.json.JSONArray = try {
    org.json.JSONArray(file(context).readText())
  } catch (_: Exception) { org.json.JSONArray() }

  /** Remember a granted tree; returns its id (the same tree granted twice keeps one id). */
  @JvmStatic
  fun addRoot(context: Context, uri: String, label: String): String {
    val roots = read(context)
    for (i in 0 until roots.length()) {
      val o = roots.getJSONObject(i)
      if (o.getString("uri") == uri) return o.getString("id")
    }
    val id = java.util.UUID.randomUUID().toString().replace("-", "").take(16)
    roots.put(org.json.JSONObject().put("id", id).put("uri", uri).put("label", label))
    file(context).writeText(roots.toString())
    return id
  }

  private fun granted(context: Context, uri: String): Boolean =
    // The debug-only test folder (src/debug) is served by the app itself, so no picker grant exists for it.
    (uri.startsWith("content://org.burrata.discovery.testdocs/") &&
      (context.applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0) ||
      context.applicationContext.contentResolver.persistedUriPermissions.any { it.uri.toString() == uri && it.isReadPermission }

  /** `id<TAB>label` per granted folder whose grant is still held. */
  @JvmStatic
  fun folders(context: Context): String {
    val roots = read(context)
    val out = StringBuilder()
    for (i in 0 until roots.length()) {
      val o = roots.getJSONObject(i)
      if (granted(context, o.getString("uri"))) out.append(o.getString("id")).append('\t').append(o.getString("label")).append('\n')
    }
    return out.toString()
  }

  private fun uriOf(context: Context, id: String): String? {
    val roots = read(context)
    for (i in 0 until roots.length()) { val o = roots.getJSONObject(i); if (o.getString("id") == id) return o.getString("uri") }
    return null
  }

  /** Audio documents under a granted folder: `locator<TAB>size<TAB>modifiedMs<TAB>mime<TAB>relativePath` per line. */
  @JvmStatic
  fun scan(context: Context, id: String): String {
    val uriText = uriOf(context, id) ?: return "ERR: unknown folder"
    if (!granted(context, uriText)) return "ERR: access to the folder was lost; choose it again"
    val resolver = context.applicationContext.contentResolver
    val tree = android.net.Uri.parse(uriText)
    val out = StringBuilder()
    var count = 0
    // Iterative walk: (document id, relative path)
    val pending = ArrayDeque<Pair<String, String>>()
    pending.add(Pair(DocumentsContract.getTreeDocumentId(tree), ""))
    try {
      while (pending.isNotEmpty() && count < MAX_FILES) {
        val (docId, prefix) = pending.removeFirst()
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, docId)
        resolver.query(
          children,
          arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE, DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED,
          ),
          null, null, null,
        )?.use { c ->
          while (c.moveToNext() && count < MAX_FILES) {
            val childId = c.getString(0)
            val name = c.getString(1) ?: continue
            if (name.contains('\t') || name.contains('\n') || name == "." || name == "..") continue
            val mime = c.getString(2) ?: ""
            val rel = if (prefix.isEmpty()) name else "$prefix/$name"
            if (mime == DocumentsContract.Document.MIME_TYPE_DIR) {
              pending.add(Pair(childId, rel))
            } else if (mime.startsWith("audio/") || AUDIO_EXT.contains(name.substringAfterLast('.', "").lowercase())) {
              val locator = DocumentsContract.buildDocumentUriUsingTree(tree, childId).toString()
              out.append(locator).append('\t').append(if (c.isNull(3)) 0 else c.getLong(3)).append('\t')
                .append(if (c.isNull(4)) 0 else c.getLong(4)).append('\t').append(mime).append('\t').append(rel).append('\n')
              count++
            }
          }
        }
      }
    } catch (e: Exception) { return "ERR: ${e.message}" }
    return out.toString()
  }

  /**
   * What [openFd] answers when opening reports "not found", which providers also do for lost access and passing
   * faults. Only `DocumentMissing` says the document is gone (a delete then leaves it out): access is still held
   * and the provider, asked separately, does not have it. [present] is null when it could not say.
   */
  fun notFoundAnswer(permitted: Boolean, present: Boolean?, message: String?): String = when {
    !permitted -> "ERR: AccessLost: no permission for this document"
    present == false -> "ERR: DocumentMissing: $message"
    else -> "ERR: Unreadable: $message"
  }

  private fun permitted(context: Context, locator: String): Boolean =
    locator.startsWith("content://org.burrata.discovery.testdocs/") && granted(context, locator.substringBefore("/document/")) ||
      context.applicationContext.contentResolver.persistedUriPermissions.any {
        it.isReadPermission && locator.startsWith(it.uri.toString().trimEnd('/') + "/")
      }

  /** Whether the provider has the document; null when it does not say. */
  private fun present(resolver: android.content.ContentResolver, uri: android.net.Uri): Boolean? {
    val id = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
    try {
      resolver.query(uri, id, null, null, null)?.use { return it.count > 0 }
    } catch (_: Exception) {}
    // The system's storage provider answers nothing at all for a missing file: look in its folder. Its ids are paths.
    if (uri.authority != "com.android.externalstorage.documents") return null
    return try {
      val document = DocumentsContract.getDocumentId(uri)
      val parent = document.substringBeforeLast('/', "")
      if (parent.isEmpty()) return null
      val tree = DocumentsContract.buildTreeDocumentUri(uri.authority, DocumentsContract.getTreeDocumentId(uri))
      resolver.query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent), id, null, null, null)?.use {
        while (it.moveToNext()) if (it.getString(0) == document) return true
        false
      }
    } catch (_: Exception) { null }
  }

  /** Open a document for reading; returns the detached file descriptor number (the caller owns and closes it). */
  @JvmStatic
  fun openFd(context: Context, locator: String): String {
    val resolver = context.applicationContext.contentResolver
    val uri = android.net.Uri.parse(locator)
    return try {
      resolver.openFileDescriptor(uri, "r")?.detachFd()?.toString() ?: "ERR: NoDescriptor: the provider gave no file"
    } catch (e: java.io.FileNotFoundException) {
      android.util.Log.w("BurrataSaf", "openFd found nothing: ${e.message}")
      notFoundAnswer(permitted(context, locator), present(resolver, uri), e.message)
    } catch (e: Exception) {
      android.util.Log.w("BurrataSaf", "openFd failed: ${e.javaClass.simpleName}: ${e.message}")
      "ERR: ${e.javaClass.simpleName}: ${e.message}"
    }
  }

  /**
   * Open the first document beside `locator` whose display name matches one of `names` (tab-separated, compared
   * without case). Returns the detached descriptor number, or `NONE`, or `ERR: ...`.
   */
  @JvmStatic
  fun openSiblingFd(context: Context, locator: String, names: String): String = try {
    val app = context.applicationContext
    val uri = android.net.Uri.parse(locator)
    val tree = DocumentsContract.buildTreeDocumentUri(uri.authority, DocumentsContract.getTreeDocumentId(uri))
    val parent = DocumentsContract.getDocumentId(uri).substringBeforeLast('/', "")
    val wanted = names.split('\t').filter { it.isNotEmpty() }
    var found: String? = null
    if (parent.isNotEmpty()) {
      val byName = HashMap<String, String>()
      app.contentResolver.query(
        DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent),
        arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME),
        null, null, null,
      )?.use { c -> while (c.moveToNext()) byName[c.getString(1).lowercase()] = c.getString(0) }
      found = wanted.firstNotNullOfOrNull { byName[it.lowercase()] }
    }
    val id = found
    if (id == null) "NONE"
    else app.contentResolver.openFileDescriptor(DocumentsContract.buildDocumentUriUsingTree(tree, id), "r")
      ?.detachFd()?.toString() ?: "NONE"
  } catch (e: Exception) { "ERR: ${e.message}" }

  /** Delete a document that lies under a granted folder. `ERR: ...` when that is not allowed or fails. */
  @JvmStatic
  fun deleteDocument(context: Context, locator: String): String {
    val app = context.applicationContext
    val roots = read(app)
    var inside = false
    for (i in 0 until roots.length()) {
      val uri = roots.getJSONObject(i).getString("uri")
      if (granted(app, uri) && locator.startsWith(uri.trimEnd('/') + "/")) inside = true
    }
    if (!inside) return "ERR: not inside a folder you granted"
    return try {
      if (android.provider.DocumentsContract.deleteDocument(app.contentResolver, android.net.Uri.parse(locator))) "ok"
      else "ERR: the folder's provider did not delete it"
    } catch (e: SecurityException) {
      "ERR: this folder was granted read-only; grant it again to allow deleting files"
    } catch (e: Exception) { "ERR: ${e.message}" }
  }

  /** Child document of `parentDocId` with this display name, or null. */
  private fun findChild(resolver: android.content.ContentResolver, tree: android.net.Uri, parentDocId: String, name: String): String? {
    val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentDocId)
    resolver.query(
      children,
      arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME),
      null, null, null,
    )?.use { c ->
      while (c.moveToNext()) if (c.getString(1) == name) return c.getString(0)
    }
    return null
  }

  /**
   * Write (create or replace) a file at a `/`-separated relative path below a granted folder from a local file,
   * creating missing sub-folders. `ok` or `ERR: ...`. Needs a write grant on the folder.
   */
  @JvmStatic
  fun writeFile(context: Context, id: String, relativePath: String, sourcePath: String): String {
    val app = context.applicationContext
    val uriText = uriOf(app, id) ?: return "ERR: unknown folder"
    if (!granted(app, uriText)) return "ERR: access to the folder was lost; choose it again"
    val parts = relativePath.split('/').filter { it.isNotEmpty() }
    if (parts.isEmpty() || parts.any { it == ".." || it == "." }) return "ERR: invalid file name"
    val resolver = app.contentResolver
    val tree = android.net.Uri.parse(uriText)
    return try {
      var parent = DocumentsContract.getTreeDocumentId(tree)
      for (dir in parts.dropLast(1)) {
        val existing = findChild(resolver, tree, parent, dir)
        parent = existing ?: run {
          val created = DocumentsContract.createDocument(
            resolver, DocumentsContract.buildDocumentUriUsingTree(tree, parent), DocumentsContract.Document.MIME_TYPE_DIR, dir,
          ) ?: return "ERR: could not create the folder $dir"
          DocumentsContract.getDocumentId(created)
        }
      }
      val name = parts.last()
      val existing = findChild(resolver, tree, parent, name)
      val target = if (existing != null) DocumentsContract.buildDocumentUriUsingTree(tree, existing)
      else DocumentsContract.createDocument(
        resolver, DocumentsContract.buildDocumentUriUsingTree(tree, parent), "audio/x-mpegurl", name,
      ) ?: return "ERR: could not create $name"
      // "wt" truncates a replaced file; the stream is closed (and flushed) before returning.
      resolver.openOutputStream(target, "wt")?.use { out -> File(sourcePath).inputStream().use { it.copyTo(out) } }
        ?: return "ERR: could not open $name for writing"
      "ok"
    } catch (e: SecurityException) {
      "ERR: this folder was granted read-only; choose it again to allow writing"
    } catch (e: Exception) { "ERR: ${e.message}" }
  }

  /** Release the grant and forget the folder. */
  @JvmStatic
  fun remove(context: Context, id: String): String {
    val app = context.applicationContext
    val roots = read(app)
    val kept = org.json.JSONArray()
    for (i in 0 until roots.length()) {
      val o = roots.getJSONObject(i)
      if (o.getString("id") == id) {
        try { app.contentResolver.releasePersistableUriPermission(android.net.Uri.parse(o.getString("uri")), android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (_: Exception) {}
      } else kept.put(o)
    }
    file(app).writeText(kept.toString())
    return "ok"
  }
}
