package org.burrata.discovery

import java.io.File
import java.io.InputStream
import java.util.zip.ZipFile
import java.util.zip.ZipInputStream

/**
 * The unpacked Python helper (`files/py`): unpacked again only when the bundled archive changes, into a
 * staging folder that replaces the old one when complete, so an interrupted unpack never leaves half a helper.
 */
object PyBundle {
  /** Identifies the archive's content from the APK's index, without reading the archive itself. */
  fun version(apk: File, entry: String): String? = try {
    ZipFile(apk).use { zip -> zip.getEntry(entry)?.let { "${it.crc}:${it.size}" } }
  } catch (_: Exception) {
    null
  }

  /** Where the outcome of this start's install is told; the Rust side waits for it (`android_ytdlp`). */
  const val STATUS = "py.status"

  /**
   * [install] on one background thread; then [STATUS] says "ready [start]" or "failed [start]". [start] names
   * this process start, so an older outcome that could not be removed is never taken for this one.
   */
  fun installInBackground(files: File, start: String, version: () -> String, open: () -> InputStream, onError: (Exception) -> Unit = {}): Thread {
    val status = File(files, STATUS)
    if (!status.delete() && status.exists()) onError(java.io.IOException("cannot remove the old outcome"))
    return kotlin.concurrent.thread(name = "py-install") {
      val outcome = try {
        install(files, version(), open = open)
        "ready"
      } catch (e: Exception) {
        onError(e)
        // Free the space again: the disk may be why it failed.
        File(files, "py.staging").deleteRecursively()
        "failed"
      }
      val next = File(files, "$STATUS.tmp")
      try {
        next.writeText("$outcome $start")
        // Written directly where it cannot be renamed: a half-written line matches nothing.
        if (!next.renameTo(status)) status.writeText("$outcome $start")
      } catch (e: java.io.IOException) {
        onError(e)
      }
    }
  }

  /** Makes `files/py` hold bundle `version`. On failure the previous helper stays and the next start retries. */
  fun install(files: File, version: String, rename: (File, File) -> Boolean = File::renameTo, open: () -> InputStream) {
    val dest = File(files, "py")
    val marker = File(files, "py.version")
    val staging = File(files, "py.staging")
    val old = File(files, "py.old")
    staging.deleteRecursively()
    // Killed between the two renames of a swap: the old helper is complete, so put it back first.
    // If it cannot be put back, stop here: it may be the only complete helper there is.
    if (!dest.exists() && old.isDirectory && !rename(old, dest)) throw java.io.IOException("cannot restore the old helper")
    old.deleteRecursively()
    if (dest.isDirectory && marker.isFile && marker.readText() == version) return
    unpack(open, staging)
    // No marker while the folders are swapped: a process killed here unpacks again.
    marker.delete()
    if (dest.exists() && !rename(dest, old)) throw java.io.IOException("cannot move the old helper aside")
    if (!rename(staging, dest)) {
      rename(old, dest)
      throw java.io.IOException("cannot put the new helper in place")
    }
    marker.writeText(version)
    old.deleteRecursively()
  }

  /** Keeps the last bytes that went by: a zip ends with its own count of entries. */
  private class Tail(source: InputStream) : java.io.FilterInputStream(source) {
    private val end = ByteArray(22)
    private var seen = 0L
    private fun keep(b: Byte) { end[(seen++ % end.size).toInt()] = b }
    override fun read(): Int = super.read().also { if (it >= 0) keep(it.toByte()) }
    override fun read(b: ByteArray, off: Int, len: Int): Int =
      super.read(b, off, len).also { n -> for (i in 0 until n) keep(b[off + i]) }
    /** The entry count in the end-of-index record, or null when the archive does not end with one. */
    fun entries(): Int? {
      if (seen < end.size) return null
      val last = ByteArray(end.size) { end[((seen + it) % end.size).toInt()] }
      if (!last.copyOf(4).contentEquals(byteArrayOf(0x50, 0x4b, 5, 6))) return null
      return (last[10].toInt() and 0xff) or ((last[11].toInt() and 0xff) shl 8)
    }
  }

  private fun unpack(open: () -> InputStream, into: File) {
    if (!into.mkdirs()) throw java.io.IOException("cannot create the helper folder")
    val root = into.canonicalPath + File.separator
    var entries = 0
    val source = Tail(open())
    ZipInputStream(source).use { zin ->
      while (true) {
        val e = zin.nextEntry ?: break
        entries++
        val out = File(into, e.name)
        if (!out.canonicalPath.startsWith(root)) continue
        if (e.isDirectory) out.mkdirs() else {
          out.parentFile?.mkdirs()
          out.outputStream().use {
            zin.copyTo(it)
            // The marker outlives many updates now: the files must be on disk before it is written.
            it.fd.sync()
          }
        }
      }
      // The entry loop also ends quietly on a cut-off archive: read on to its end and compare.
      val buffer = ByteArray(8192)
      while (source.read(buffer) >= 0) Unit
    }
    if (entries == 0 || source.entries() != entries) throw java.io.IOException("the helper archive is incomplete")
  }
}
