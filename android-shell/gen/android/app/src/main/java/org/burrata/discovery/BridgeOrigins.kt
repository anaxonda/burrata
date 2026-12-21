package org.burrata.discovery

import java.net.URI

internal fun validRemoteOrigin(origin: String): Boolean {
  val uri = try { URI(origin) } catch (_: Exception) { return false }
  val host = uri.host ?: return false
  if (uri.port != -1 && uri.port !in 1..65535) return false
  val suffix = if (uri.port == -1) "" else ":${uri.port}"
  return origin == "https://$host$suffix"
}

// pin is the normalized SHA-256 fingerprint held by the pinning client.
internal fun bridgeOrigins(addr: String, remote: String?, pin: String?): Set<String> {
  val port = addr.substringAfterLast(':').toIntOrNull() ?: return emptySet()
  if (addr != "127.0.0.1:$port" || port !in 1..65535) return emptySet()
  val local = "http://$addr"
  return if (remote != null && pin != null && validRemoteOrigin(remote)) {
    setOf(local, remote)
  } else setOf(local)
}

// Both inputs are normalized SHA-256 fingerprints. Unknown never matches.
internal fun matchesPin(expected: String?, presented: String?): Boolean =
  expected != null && expected == presented
