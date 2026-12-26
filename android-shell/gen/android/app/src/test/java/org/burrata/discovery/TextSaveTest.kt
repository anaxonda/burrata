package org.burrata.discovery

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TextSaveTest {
  @Test fun fileNamesHaveNoPathOrReservedCharacters() {
    assertEquals("playlist.m3u8", safeFileName("playlist.m3u8"))
    assertEquals("_.._a_b_.m3u8", safeFileName("/../a\\b?.m3u8"))
    assertEquals("a_b.txt", safeFileName("a\nb.txt"))
    assertEquals("hidden", safeFileName("..hidden"))
    assertEquals("file.txt", safeFileName("  ... "))
  }

  @Test fun longNamesKeepTheirExtension() {
    val name = safeFileName("x".repeat(300) + ".m3u8")
    assertEquals(120, name.length)
    assertTrue(name.endsWith(".m3u8"))
  }
}
