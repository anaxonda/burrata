package org.burrata.discovery

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.SocketTimeoutException
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Finds the Burrata that is showing a typed eight-digit pairing number on the local network.
 * The wire format is the one in crates/burrata-remote/src/discover.rs (see docs/specs/pairing-discovery.md):
 * probe "BPR1" | nonce(16) | tag(8), reply "BPA1" | nonce(16) | port(2, big endian) | fingerprint(32) | mac(32).
 * The reply is authenticated with a key stretched from the number, so the certificate fingerprint it
 * carries comes from a host that knows the number; the app then pins exactly that certificate.
 */
object PairDiscovery {
  const val PORT = 47870
  private const val ROUNDS = 100_000
  private const val NONCE = 16
  private const val TAG = 8
  private const val REPLY = 4 + NONCE + 2 + 32 + 32
  private val MULTICAST = "239.255.71.87"

  data class Found(val address: String, val fingerprint: String)

  fun digits(code: String): String? {
    val text = code.filter { it != ' ' && it != '-' && it != '\t' }
    return if (text.length == 8 && text.all { it in '0'..'9' }) text else null
  }

  private fun ascii(text: String) = text.toByteArray(Charsets.US_ASCII)

  /** SHA-256 of the label and number, then [ROUNDS] more rounds. */
  internal fun stretch(digits: String): ByteArray {
    val sha = MessageDigest.getInstance("SHA-256")
    sha.update(ascii("burrata/pair/v1\u0000"))
    sha.update(ascii(digits))
    var key = sha.digest()
    repeat(ROUNDS) { key = sha.digest(key) }
    return key
  }

  internal fun tag(key: ByteArray): ByteArray {
    val sha = MessageDigest.getInstance("SHA-256")
    sha.update(ascii("burrata/pair/tag\u0000"))
    sha.update(key)
    return sha.digest().copyOf(TAG)
  }

  internal fun probe(nonce: ByteArray, key: ByteArray): ByteArray = ascii("BPR1") + nonce + tag(key)

  internal fun mac(key: ByteArray, nonce: ByteArray, port: ByteArray, fingerprint: ByteArray): ByteArray {
    val mac = Mac.getInstance("HmacSHA256")
    mac.init(SecretKeySpec(key, "HmacSHA256"))
    mac.update(ascii("burrata/pair/reply/v1\u0000"))
    mac.update(nonce)
    mac.update(port)
    mac.update(fingerprint)
    return mac.doFinal()
  }

  /** The port and the fingerprint (upper-case hex) of a reply that answers [nonce] and proves the number, or null. */
  internal fun verify(packet: ByteArray, length: Int, nonce: ByteArray, key: ByteArray): Pair<Int, String>? {
    if (length != REPLY || String(packet, 0, 4, Charsets.US_ASCII) != "BPA1") return null
    if (!MessageDigest.isEqual(packet.copyOfRange(4, 4 + NONCE), nonce)) return null
    val portBytes = packet.copyOfRange(4 + NONCE, 6 + NONCE)
    val fingerprint = packet.copyOfRange(6 + NONCE, 6 + NONCE + 32)
    val theirs = packet.copyOfRange(6 + NONCE + 32, REPLY)
    if (!MessageDigest.isEqual(mac(key, nonce, portBytes, fingerprint), theirs)) return null
    val port = ((portBytes[0].toInt() and 0xff) shl 8) or (portBytes[1].toInt() and 0xff)
    if (port == 0) return null
    return port to fingerprint.joinToString("") { "%02X".format(it) }
  }

  private fun targets(): List<InetAddress> {
    val out = mutableListOf<InetAddress>(InetAddress.getByName("255.255.255.255"), InetAddress.getByName(MULTICAST))
    try {
      for (network in NetworkInterface.getNetworkInterfaces()) {
        if (!network.isUp || network.isLoopback) continue
        for (address in network.interfaceAddresses) {
          val broadcast = address.broadcast
          if (broadcast is Inet4Address) out.add(broadcast)
        }
      }
    } catch (_: Exception) {}
    return out
  }

  /** Blocking: call off the main thread. Null when nothing answers within [timeoutMs]. */
  fun find(code: String, timeoutMs: Int = 3000): Found? {
    val digits = digits(code) ?: return null
    val key = stretch(digits)
    val nonce = ByteArray(NONCE).also { SecureRandom().nextBytes(it) }
    val packet = probe(nonce, key)
    DatagramSocket().use { socket ->
      socket.broadcast = true
      fun send() {
        for (target in targets()) {
          try { socket.send(DatagramPacket(packet, packet.size, target, PORT)) } catch (_: Exception) {}
        }
      }
      send()
      val deadline = System.currentTimeMillis() + timeoutMs
      var resend = System.currentTimeMillis() + 900
      val buffer = ByteArray(256)
      while (true) {
        val now = System.currentTimeMillis()
        if (now >= deadline) return null
        if (now >= resend) { send(); resend = now + 900 }
        socket.soTimeout = minOf(300L, deadline - now).toInt().coerceAtLeast(1)
        val reply = DatagramPacket(buffer, buffer.size)
        try { socket.receive(reply) } catch (_: SocketTimeoutException) { continue }
        val verified = verify(buffer, reply.length, nonce, key) ?: continue
        val host = reply.address.hostAddress ?: continue
        val bracketed = if (host.contains(':')) "[$host]" else host
        return Found("https://$bracketed:${verified.first}", verified.second)
      }
    }
  }
}
