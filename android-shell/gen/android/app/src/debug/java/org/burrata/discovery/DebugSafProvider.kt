package org.burrata.discovery

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import java.io.File
import java.io.FileNotFoundException

/**
 * Debug-builds-only test folder served through the real DocumentsContract API, so the folder import and
 * playback path can be exercised on a device without browsing any user folder. A release build ignores it.
 */
class DebugSafProvider : DocumentsProvider() {
  private fun debuggable() = (context!!.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0
  private fun base(): File = File(context!!.filesDir, "saf-test").apply { mkdirs() }
  private fun fileFor(documentId: String): File {
    val f = if (documentId == "root") base() else File(base(), documentId.removePrefix("root/"))
    if (!f.canonicalPath.startsWith(base().canonicalPath)) throw FileNotFoundException(documentId)
    return f
  }
  private fun idFor(f: File): String = if (f == base()) "root" else "root/" + f.relativeTo(base()).path

  override fun onCreate() = true

  override fun queryRoots(projection: Array<out String>?): Cursor {
    val c = MatrixCursor(projection ?: arrayOf(Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_FLAGS))
    return c
  }

  private fun row(c: MatrixCursor, f: File) {
    if (!debuggable()) throw FileNotFoundException("not available")
    val dir = f.isDirectory
    c.newRow().add(Document.COLUMN_DOCUMENT_ID, idFor(f)).add(Document.COLUMN_DISPLAY_NAME, if (f == base()) "Burrata test folder" else f.name)
      .add(Document.COLUMN_MIME_TYPE, if (dir) Document.MIME_TYPE_DIR else "audio/wav").add(Document.COLUMN_SIZE, if (dir) null else f.length())
      .add(Document.COLUMN_LAST_MODIFIED, f.lastModified()).add(Document.COLUMN_FLAGS, if (dir) 0 else Document.FLAG_SUPPORTS_DELETE)
  }
  private val columns = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED, Document.COLUMN_FLAGS)

  override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor =
    MatrixCursor(projection ?: columns).also { row(it, fileFor(documentId)) }

  override fun queryChildDocuments(parentDocumentId: String, projection: Array<out String>?, sortOrder: String?): Cursor =
    MatrixCursor(projection ?: columns).also { c -> fileFor(parentDocumentId).listFiles()?.sortedBy { it.name }?.forEach { row(c, it) } }

  override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean =
    documentId == parentDocumentId || documentId.startsWith("$parentDocumentId/")

  override fun deleteDocument(documentId: String) {
    if (!debuggable()) throw FileNotFoundException("not available")
    if (!fileFor(documentId).delete()) throw FileNotFoundException("not deleted")
  }

  override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor {
    if (!debuggable()) throw FileNotFoundException("not available")
    return ParcelFileDescriptor.open(fileFor(documentId), ParcelFileDescriptor.MODE_READ_ONLY)
  }

  companion object {
    const val AUTHORITY = "org.burrata.discovery.testdocs"

    @JvmStatic
    fun isTestTree(uri: String) = uri.startsWith("content://$AUTHORITY/")

    /** A 3 second 440 Hz mono tone at low level, as a 16-bit 22.05 kHz WAV. */
    private fun tone(): ByteArray {
      val rate = 22050; val samples = rate * 3
      val out = java.io.ByteArrayOutputStream()
      fun le(v: Int, n: Int) { for (i in 0 until n) out.write((v shr (8 * i)) and 0xff) }
      out.write("RIFF".toByteArray()); le(36 + samples * 2, 4); out.write("WAVEfmt ".toByteArray())
      le(16, 4); le(1, 2); le(1, 2); le(rate, 4); le(rate * 2, 4); le(2, 2); le(16, 2)
      out.write("data".toByteArray()); le(samples * 2, 4)
      for (i in 0 until samples) le((Math.sin(2 * Math.PI * 440 * i / rate) * 3000).toInt(), 2)
      return out.toByteArray()
    }

    @JvmStatic
    fun createTestFolder(context: Context): String {
      val dir = File(File(context.filesDir, "saf-test"), "Test Artist/Test Album").apply { mkdirs() }
      File(dir, "01 Test Tone.wav").writeBytes(tone())
      val tree = DocumentsContract.buildTreeDocumentUri(AUTHORITY, "root").toString()
      return SafLibrary.addRoot(context, tree, "Burrata test folder")
    }
  }
}

/** `adb shell am broadcast -a org.burrata.discovery.DEBUG_ADD_TEST_FOLDER -n org.burrata.discovery/.DebugSafReceiver` (debug builds only). */
class DebugSafReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    if ((context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) == 0) return
    DebugSafProvider.createTestFolder(context)
  }
}
