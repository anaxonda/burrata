package org.burrata.discovery

// Main-thread only. A ticket owns the reply proxy and id through its reply closure.
// Identity (not just the id, which can repeat after reload) guards late completions.
internal class BridgeRequests {
  var document = Any()
    private set
  private val pending = mutableMapOf<String, Ticket>()

  inner class Ticket(val kind: String, private var reply: ((Any) -> Unit)?) {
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

// Deny new methods by default. Only display controls and deliberate exit are remote.
internal fun remoteAllowed(method: String): Boolean = when (method) {
  "setBarsLight", "keepScreenOn", "remoteInfo", "forgetRemote" -> true
  else -> false
}
