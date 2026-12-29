package org.burrata.discovery

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PlaybackCacheTest {
  @get:Rule val temp = TemporaryFolder()

  @Test fun readsDaemonLookupButNeverFollowsPathsOrLinks() {
    val directory = temp.newFolder()
    val index = artworkIndex("https://example.org/logo")
    assertEquals("5fbdbf86505e3c5e85ef0cf7b4219246b398fa4667ce34b941b781ea6d25cf6c.lookup", index)
    val record = File(directory, index)
    val image = File(directory, "a".repeat(64) + ".jpg")
    image.writeBytes(byteArrayOf(1))
    record.writeText(image.name)
    assertEquals(image, cachedArtwork(directory, index))

    record.writeText(image.absolutePath)
    assertNull(cachedArtwork(directory, index))
    val link = File(directory, "b".repeat(64) + ".jpg")
    Files.createSymbolicLink(link.toPath(), image.toPath())
    record.writeText(link.name)
    assertNull(cachedArtwork(directory, index))
    record.writeText("x".repeat(81))
    assertNull(cachedArtwork(directory, index))
  }
}
