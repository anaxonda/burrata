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

  /**
   * Child documents of `parentDocId` by display name. A folder that cannot be listed completely is an error: a
   * file must never seem to be missing. A name that is there twice has null as its document.
   */
  private fun children(resolver: android.content.ContentResolver, tree: android.net.Uri, parentDocId: String): Map<String, String?> {
    val cursor = resolver.query(
      DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentDocId),
      arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME),
      null, null, null,
    ) ?: throw java.io.IOException("the folder could not be listed")
    return cursor.use { c ->
      if (c.extras?.getBoolean(DocumentsContract.EXTRA_LOADING) == true || c.extras?.getString(DocumentsContract.EXTRA_ERROR) != null) {
        throw java.io.IOException("the folder could not be listed completely")
      }
      val found = HashMap<String, String?>()
      while (c.moveToNext()) {
        val name = c.getString(1) ?: continue
        found[name] = if (found.containsKey(name)) null else c.getString(0)
      }
      found
    }
  }

  private fun pick(children: Map<String, String?>, name: String): String? =
    if (!children.containsKey(name)) null else children[name] ?: throw java.io.IOException("the folder has more than one $name")

  private fun findChild(resolver: android.content.ContentResolver, tree: android.net.Uri, parentDocId: String, name: String): String? =
    pick(children(resolver, tree, parentDocId), name)

  private fun hex(digest: java.security.MessageDigest) = digest.digest().joinToString("") { "%02x".format(it) }

  private fun sha256(bytes: ByteArray) = hex(java.security.MessageDigest.getInstance("SHA-256").apply { update(bytes) })

  private fun sha256(resolver: android.content.ContentResolver, uri: android.net.Uri): String {
    val digest = java.security.MessageDigest.getInstance("SHA-256")
    (resolver.openInputStream(uri) ?: throw java.io.IOException("the file could not be read")).use { input ->
      val buffer = ByteArray(64 * 1024)
      while (true) { val n = input.read(buffer); if (n < 0) break; digest.update(buffer, 0, n) }
    }
    return hex(digest)
  }

  private fun pathParts(relativePath: String): List<String>? =
    relativePath.split('/').filter { it.isNotEmpty() }.takeIf { p -> p.isNotEmpty() && p.none { it == ".." || it == "." } }

  /**
   * One line per given path (`/`-separated, below a granted folder, one per line): the SHA-256 of the file there,
   * `NONE` when there is none, or `ERR: ...`.
   */
  @JvmStatic
  fun fileDigests(context: Context, id: String, relativePaths: String): String {
    val app = context.applicationContext
    val uriText = uriOf(app, id)
    val lost = if (uriText == null) "ERR: unknown folder"
    else if (!granted(app, uriText)) "ERR: access to the folder was lost; choose it again" else null
    val tree = android.net.Uri.parse(uriText ?: "")
    // Each folder is listed once.
    val listed = HashMap<String, Map<String, String?>>()
    return relativePaths.split('\n').filter { it.isNotEmpty() }.joinToString("\n") { path ->
      lost ?: try {
        var document: String? = DocumentsContract.getTreeDocumentId(tree)
        for (part in pathParts(path) ?: throw java.io.IOException("invalid file name")) {
          val folder = document ?: break
          document = pick(listed.getOrPut(folder) { children(app.contentResolver, tree, folder) }, part)
        }
        document?.let { sha256(app.contentResolver, DocumentsContract.buildDocumentUriUsingTree(tree, it)) } ?: "NONE"
      } catch (e: Exception) { "ERR: ${e.message}".replace('\n', ' ').replace('\r', ' ') }
    }
  }

  private fun column(resolver: android.content.ContentResolver, uri: android.net.Uri, name: String): String? =
    resolver.query(uri, arrayOf(name), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }

  /** Rename and return the document's new URI. The provider may have chosen another name: check with [named]. */
  private fun rename(resolver: android.content.ContentResolver, uri: android.net.Uri, name: String): android.net.Uri =
    DocumentsContract.renameDocument(resolver, uri, name) ?: throw java.io.IOException("the file could not be renamed")

  private fun named(resolver: android.content.ContentResolver, uri: android.net.Uri, name: String): Boolean =
    column(resolver, uri, DocumentsContract.Document.COLUMN_DISPLAY_NAME) == name

  private fun discard(resolver: android.content.ContentResolver, uri: android.net.Uri) {
    try { DocumentsContract.deleteDocument(resolver, uri) } catch (e: Exception) {
      android.util.Log.w("BurrataSaf", "a temporary playlist file was left behind: ${e.message}")
    }
  }

  private fun fill(resolver: android.content.ContentResolver, uri: android.net.Uri, bytes: ByteArray) {
    (resolver.openOutputStream(uri, "wt") ?: throw java.io.IOException("the file could not be opened for writing"))
      .use { it.write(bytes) }
    if (sha256(resolver, uri) != sha256(bytes)) throw java.io.IOException("the file was not written completely")
  }

  /** Create a complete new file. Providers never replace a file on creation; on failure only our own file is removed. */
  private fun createFilled(
    resolver: android.content.ContentResolver, tree: android.net.Uri, parent: String, name: String, bytes: ByteArray,
  ): android.net.Uri {
    var made = DocumentsContract.createDocument(
      resolver, DocumentsContract.buildDocumentUriUsingTree(tree, parent), "audio/x-mpegurl", name,
    ) ?: throw java.io.IOException("could not create $name")
    try {
      // A provider may append an extension, or a number when a similar name (other case) is taken.
      if (!named(resolver, made, name)) made = rename(resolver, made, name)
      if (!named(resolver, made, name)) throw java.io.IOException("a file with a similar name as $name is already there")
      fill(resolver, made, bytes)
      return made
    } catch (e: Exception) {
      discard(resolver, made)
      throw e
    }
  }

  /**
   * Write a file at a `/`-separated relative path below a granted folder from a local file, creating missing
   * sub-folders. `expected` is the SHA-256 of the file that may be replaced, or empty when there must be none:
   * anything else found there is left alone and answered with `CONFLICT`. Otherwise the SHA-256 of what was
   * written, or `ERR: ...`; after an error the earlier file is still there. Needs a write grant on the folder.
   */
  @JvmStatic
  fun writeFile(context: Context, id: String, relativePath: String, sourcePath: String, expected: String): String {
    val app = context.applicationContext
    val uriText = uriOf(app, id) ?: return "ERR: unknown folder"
    if (!granted(app, uriText)) return "ERR: access to the folder was lost; choose it again"
    val parts = pathParts(relativePath) ?: return "ERR: invalid file name"
    val resolver = app.contentResolver
    val tree = android.net.Uri.parse(uriText)
    return try {
      val bytes = File(sourcePath).readBytes()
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
      val old = findChild(resolver, tree, parent, name)?.let { DocumentsContract.buildDocumentUriUsingTree(tree, it) }
      if ((if (old == null) "" else sha256(resolver, old)) != expected) return "CONFLICT"
      if (old == null) {
        createFilled(resolver, tree, parent, name, bytes)
        return sha256(bytes)
      }
      val flags = column(resolver, old, DocumentsContract.Document.COLUMN_FLAGS)?.toIntOrNull() ?: 0
      if (flags and DocumentsContract.Document.FLAG_SUPPORTS_RENAME != 0) {
        if (!replaceStaged(resolver, tree, parent, name, old, bytes, expected)) return "CONFLICT"
      } else {
        // This provider cannot swap files: write in place and put the earlier text back when that fails.
        val before = (resolver.openInputStream(old) ?: return "ERR: could not read $name").use { it.readBytes() }
        if (sha256(before) != expected) return "CONFLICT"
        try { fill(resolver, old, bytes) } catch (e: Exception) {
          fill(resolver, old, before)
          throw e
        }
      }
      sha256(bytes)
    } catch (e: SecurityException) {
      "ERR: this folder was granted read-only; choose it again to allow writing"
    } catch (e: Exception) { "ERR: ${e.message}" }
  }

  /** Write the new file completely beside the old one, then swap their names. False when the old one changed meanwhile. */
  private fun replaceStaged(
    resolver: android.content.ContentResolver, tree: android.net.Uri, parent: String, name: String,
    old: android.net.Uri, bytes: ByteArray, expected: String,
  ): Boolean {
    val token = java.util.UUID.randomUUID().toString().take(8)
    var staged = createFilled(resolver, tree, parent, ".burrata-new-$token-$name", bytes)
    val aside: android.net.Uri
    try {
      if (sha256(resolver, old) != expected) { discard(resolver, staged); return false }
      aside = rename(resolver, old, ".burrata-old-$token-$name")
    } catch (e: Exception) {
      discard(resolver, staged)
      throw e
    }
    try {
      staged = rename(resolver, staged, name)
      if (!named(resolver, staged, name)) throw java.io.IOException("a file with a similar name as $name is already there")
    } catch (e: Exception) {
      discard(resolver, staged)
      try { rename(resolver, aside, name) } catch (_: Exception) {
        throw java.io.IOException("${e.message}; the earlier file is kept as .burrata-old-$token-$name")
      }
      throw e
    }
    discard(resolver, aside)
    return true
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
