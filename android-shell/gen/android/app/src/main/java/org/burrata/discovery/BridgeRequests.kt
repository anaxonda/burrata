package org.burrata.discovery

import java.io.File
import java.io.InputStream
import java.io.InterruptedIOException
import java.io.OutputStream
import java.util.UUID

// Only remove the private staging file and its empty operation directory.
internal fun discardImport(file: File) {
  file.delete()
  file.parentFile?.delete()
}

// Main-thread only except for cooperative backup cancellation and copying. A ticket owns the reply proxy and id through its reply closure.
// Identity (not just the id, which can repeat after reload) guards late completions.
internal class BridgeRequests {
  var document = Any()
    private set
  private val pending = mutableMapOf<String, Ticket>()

  inner class Ticket(val kind: String, private var reply: ((Any) -> Unit)?) {
    @Volatile private var cancelled = false

    fun checkActive() {
      if (cancelled) throw InterruptedIOException("Backup cancelled")
    }

    fun stageImport(cache: File): File {
      checkActive()
      val dir = File(cache, "backup-import-${UUID.randomUUID()}")
      if (!dir.mkdir()) throw java.io.IOException("Could not stage backup")
      return File(dir, "import.burrata-backup")
    }

    fun copyBackup(source: InputStream, sink: OutputStream) {
      val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
      while (true) {
        checkActive()
        val count = source.read(buffer)
        checkActive()
        if (count < 0) return
        sink.write(buffer, 0, count)
      }
    }

    var unregister: (() -> Unit)? = null
    val current get() = pending[kind] === this

    fun finish(value: Any) {
      if (!current) return
      val send = reply
      cancel()
      send?.invoke(value)
    }

    fun cancel() {
      if (!current) return
      cancelled = true
      pending.remove(kind)
      reply = null
      unregister?.invoke()
      unregister = null
    }
  }

  fun begin(kind: String, reply: (Any) -> Unit): Ticket? {
    if (kind in pending) return null
    return Ticket(kind, reply).also { pending[kind] = it }
  }

  fun invalidate() {
    document = Any()
    pending.values.toList().forEach { it.cancel() }
  }
}

// Deny new methods by default. Only display controls, lyric searches and deliberate exit are remote.
internal fun remoteAllowed(method: String): Boolean = when (method) {
  "setBarsLight", "keepScreenOn", "remoteInfo", "forgetRemote", "searchLyrics" -> true
  else -> false
}
