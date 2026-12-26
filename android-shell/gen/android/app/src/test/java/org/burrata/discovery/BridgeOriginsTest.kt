package org.burrata.discovery

import org.junit.Assert.assertEquals
import org.junit.Test

class BridgeOriginsTest {
  @Test fun backupCopyIsolation() = main()
  private val addr = "127.0.0.1:8787"
  private val local = "http://$addr"
  private val remote = "https://host.local:9443"
  private val pin = "AB".repeat(32)

  @Test fun exactOriginsOnly() {
    assertEquals(setOf(local), bridgeOrigins(addr, null, null))
    assertEquals(setOf(local), bridgeOrigins(addr, remote, null))
    assertEquals(setOf(local, remote), bridgeOrigins(addr, remote, pin))
    for (bad in listOf("*", "https://*.example.org", "http://host", "https://a@host", "$remote/", "$remote?x", "$remote#fragment", "https://host:65536")) {
      assertEquals(setOf(local), bridgeOrigins(addr, bad, pin))
    }
  }

  @Test fun invalidDaemonFailsClosed() {
    for (bad in listOf("", "localhost:1", "127.0.0.1:0", "127.0.0.1:65536", "$addr/path", "0.0.0.0:80")) {
      assertEquals(emptySet<String>(), bridgeOrigins(bad, remote, pin))
    }
  }

  @Test fun trustedTlsStillRequiresCurrentPin() {
    assertEquals(true, matchesPin(pin, pin))
    assertEquals(false, matchesPin(pin, "CD".repeat(32)))
    assertEquals(false, matchesPin(pin, null))
    assertEquals(false, matchesPin(null, null))
  }

  @Test fun navigationDropsOldResultsEvenWhenIdsRepeat() {
    val requests = BridgeRequests()
    val replies = mutableListOf<Any>()
    val old = requests.begin("tree") { replies.add(it) }!!
    assertEquals(null, requests.begin("tree") { replies.add(it) })
    requests.invalidate()
    val next = requests.begin("tree") { replies.add(it) }!!
    old.finish("old")
    next.finish("new")
    next.finish("duplicate")
    assertEquals(listOf("new"), replies)
  }

  @Test fun remoteRequestsDefaultToRefused() {
    for (method in listOf("pickFolder", "pickBackupFile", "saveTextFile", "scanQr", "requestMic", "newMethod")) {
      assertEquals(false, remoteAllowed(method))
    }
    assertEquals(true, remoteAllowed("forgetRemote"))
  }
}
