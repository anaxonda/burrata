package org.burrata.discovery

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class PyBundleTest {
  @get:Rule val temp = TemporaryFolder()

  private fun zip(vararg files: Pair<String, String>): ByteArray {
    val bytes = ByteArrayOutputStream()
    ZipOutputStream(bytes).use { out ->
      for ((name, text) in files) { out.putNextEntry(ZipEntry(name)); out.write(text.toByteArray()); out.closeEntry() }
    }
    return bytes.toByteArray()
  }

  private var opened = 0
  private fun source(bytes: ByteArray): () -> InputStream = { opened++; ByteArrayInputStream(bytes) }
  private fun File.module(name: String) = File(this, "py/lib/$name")

  @Test fun unpacksOnlyWhenTheContentChanges() {
    val files = temp.root
    repeat(3) { PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one"))) }
    assertEquals(1, opened)
    PyBundle.install(files, "2", open = source(zip("lib/b.py" to "two")))
    assertEquals(2, opened)
    assertEquals("two", files.module("b.py").readText())
    assertFalse(files.module("a.py").exists())
    assertFalse(File(files, "py.staging").exists())
    assertFalse(File(files, "py.old").exists())
  }

  @Test fun anInterruptedUnpackKeepsTheWholeOldHelperAndRetries() {
    val files = temp.root
    PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one")))
    val next = zip("lib/a.py" to "new", "lib/c.py" to "x".repeat(100_000))
    val broken: () -> InputStream = {
      object : InputStream() {
        private val inner = ByteArrayInputStream(next)
        private var left = 60
        override fun read(): Int = if (left-- > 0) inner.read() else throw IOException("disk full")
      }
    }
    assertThrows(IOException::class.java) { PyBundle.install(files, "2", open = broken) }
    assertEquals("one", files.module("a.py").readText())
    assertEquals("1", File(files, "py.version").readText())
    PyBundle.install(files, "2", open = source(next))
    assertEquals("new", files.module("a.py").readText())
    assertEquals(100_000L, files.module("c.py").length())
  }

  @Test fun aKillBetweenTheFolderSwapsUnpacksAgain() {
    val files = temp.root
    PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one")))
    File(files, "py.version").delete()
    File(files, "py").renameTo(File(files, "py.old"))
    PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one")))
    assertEquals("one", files.module("a.py").readText())
    assertFalse(File(files, "py.old").exists())
  }

  @Test fun theVersionFollowsTheArchiveContentNotTheApk() {
    fun apk(name: String, bundle: String, other: String) =
      temp.newFile(name).apply { writeBytes(zip("assets/pybundle.zip" to bundle, "classes.dex" to other)) }
    val first = PyBundle.version(apk("a.apk", "bundle", "code"), "assets/pybundle.zip")
    assertEquals(first, PyBundle.version(apk("b.apk", "bundle", "new code"), "assets/pybundle.zip"))
    assertNotEquals(first, PyBundle.version(apk("c.apk", "other bundle", "code"), "assets/pybundle.zip"))
    assertNull(PyBundle.version(File(temp.root, "missing.apk"), "assets/pybundle.zip"))
  }

  @Test fun aFailedRenameNeverLosesTheOnlyCompleteHelper() {
    val bytes = zip("lib/a.py" to "new")
    // The first, second and third rename of a run fail in turn, starting from a killed swap or a good install.
    for (killedSwap in listOf(true, false)) for (failing in 1..3) {
      val files = temp.newFolder()
      PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one")))
      if (killedSwap) { File(files, "py.version").delete(); File(files, "py").renameTo(File(files, "py.old")) }
      var renames = 0
      val rename = { from: File, to: File -> ++renames != failing && from.renameTo(to) }
      val broken: () -> InputStream = if (killedSwap && failing == 1) ({ throw IOException("disk full") }) else source(bytes)
      try { PyBundle.install(files, "2", rename, broken) } catch (_: IOException) {}
      val kept = listOf("py", "py.old").map { File(files, "$it/lib/a.py") }.filter { it.isFile }
      assertFalse("killedSwap=$killedSwap failing=$failing", kept.isEmpty())
    }
  }

  @Test fun aCutOffArchiveReplacesNothing() {
    val files = temp.root
    PyBundle.install(files, "1", open = source(zip("lib/a.py" to "one")))
    val whole = zip("lib/a.py" to "new", "lib/b.py" to "two", "lib/c.py" to "three")
    fun at(signature: Int, nth: Int) = (0..whole.size - 4).filter {
      whole[it] == 0x50.toByte() && whole[it + 1] == 0x4b.toByte() && whole[it + 2] == signature.toByte() && whole[it + 3] == (signature + 1).toByte()
    }[nth]
    // Between entries, before the index, inside the index, and one byte short.
    for (length in listOf(at(3, 1), at(3, 2), at(1, 0), at(1, 1), whole.size - 1)) {
      assertThrows("cut at $length", IOException::class.java) { PyBundle.install(files, "2", open = source(whole.copyOf(length))) }
      assertEquals("one", files.module("a.py").readText())
      assertEquals("1", File(files, "py.version").readText())
    }
    val damaged = whole.copyOf().also { it[at(3, 1) - 20] = (it[at(3, 1) - 20] + 1).toByte() }
    assertThrows(IOException::class.java) { PyBundle.install(files, "2", open = source(damaged)) }
    PyBundle.install(files, "2", open = source(whole))
    assertEquals("three", files.module("c.py").readText())
  }

  @Test fun installingDoesNotBlockTheCallerAndTellsTheOutcome() {
    val files = temp.root
    val status = File(files, PyBundle.STATUS)
    status.writeText("ready s0") // left by the last start
    val gate = java.util.concurrent.CountDownLatch(1)
    val bytes = zip("lib/a.py" to "one")
    val worker = PyBundle.installInBackground(files, "s1", { "1" }, { gate.await(); ByteArrayInputStream(bytes) })
    // The caller is back while the archive is still unread, and the old outcome is gone.
    assertFalse(status.exists())
    assertFalse(File(files, "py").exists())
    gate.countDown()
    worker.join(10_000)
    assertEquals("ready s1", status.readText())

    var failures = 0
    PyBundle.installInBackground(files, "s2", { "2" }, { throw IOException("disk full") }, { failures++ }).join(10_000)
    assertEquals("failed s2", status.readText())
    assertEquals(1, failures)
    assertFalse(File(files, "py.staging").exists())
    // The next start tries again.
    PyBundle.installInBackground(files, "s3", { "2" }, source(bytes)).join(10_000)
    assertEquals("ready s3", status.readText())
    assertEquals("2", File(files, "py.version").readText())
  }

  @Test fun anOutcomeThatCannotBeRemovedOrRenamedOverIsNotTakenForThisStarts() {
    val files = temp.root
    // A folder in the way, with something in it: neither delete nor rename can replace it.
    File(files, PyBundle.STATUS).mkdirs()
    File(files, "${PyBundle.STATUS}/x").writeText("")
    var failures = 0
    PyBundle.installInBackground(files, "s1", { "1" }, source(zip("lib/a.py" to "one")), { failures++ }).join(10_000)
    // Both the failed removal and the failed fallback write are reported, and the helper is installed.
    assertEquals(2, failures)
    assertEquals("1", File(files, "py.version").readText())
  }
}
