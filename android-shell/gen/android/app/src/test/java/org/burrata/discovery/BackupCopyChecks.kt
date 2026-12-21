package org.burrata.discovery

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.InterruptedIOException
import java.nio.file.Files

// Also runnable with just the Kotlin stdlib when the Android SDK is unavailable.
fun main() {
  val root = Files.createTempDirectory("backup-copy").toFile()
  try {
    val requests = BridgeRequests()
    val old = requests.begin("pickBackupFile") { error("obsolete reply") }!!
    val first = old.stageImport(root)
    first.writeText("old")
    val sink = ByteArrayOutputStream()
    val source = object : ByteArrayInputStream(ByteArray(16384)) {
      override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
        val count = super.read(bytes, offset, length)
        requests.invalidate()
        return count
      }
    }
    try {
      old.copyBackup(source, sink)
      error("copy continued after invalidation")
    } catch (_: InterruptedIOException) {
      check(sink.size() == 0)
    }
    val current = requests.begin("pickBackupFile") {}!!
    val second = current.stageImport(root)
    check(first.parentFile != second.parentFile && first.readText() == "old")
    val data = ByteArray(25000) { it.toByte() }
    second.outputStream().use { current.copyBackup(data.inputStream(), it) }
    discardImport(first)
    check(!first.parentFile.exists() && second.readBytes().contentEquals(data))
    old.finish("old")
    current.finish("new")
  } finally {
    root.deleteRecursively()
  }
}
