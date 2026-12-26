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

  private fun unpack(open: () -> InputStream, into: File) {
    if (!into.mkdirs()) throw java.io.IOException("cannot create the helper folder")
    val root = into.canonicalPath + File.separator
    var files = 0
    ZipInputStream(open()).use { zin ->
      while (true) {
        val e = zin.nextEntry ?: break
        val out = File(into, e.name)
        if (!out.canonicalPath.startsWith(root)) continue
        if (e.isDirectory) out.mkdirs() else {
          out.parentFile?.mkdirs()
          out.outputStream().use {
            zin.copyTo(it)
            // The marker outlives many updates now: the files must be on disk before it is written.
            it.fd.sync()
          }
          files++
        }
      }
    }
    // A cut-off archive ends the entry loop without an error.
    if (files == 0) throw java.io.IOException("the helper archive is empty")
  }
}
