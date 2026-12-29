package org.burrata.discovery

import android.app.Notification
import android.graphics.Bitmap
import android.media.MediaMetadata
import android.os.Handler
import android.os.Looper
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit.SECONDS
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test

class PlaybackArtworkTest {
  private val context = InstrumentationRegistry.getInstrumentation().targetContext
  private val directory = Files.createTempDirectory(context.cacheDir.toPath(), "covers").toFile()
  private val images = LinkedBlockingQueue<Bitmap>()
  private val fills = LinkedBlockingQueue<String>()
  private val release = CountDownLatch(1)
  private val artwork = PlaybackArtwork(directory, Handler(Looper.getMainLooper()), { key ->
    fills.add(key)
    release.await(5, SECONDS)
    cache(key, 1024)
  }) { images.add(it) }

  @After fun close() {
    release.countDown()
    artwork.close()
    directory.deleteRecursively()
  }

  private fun cache(key: String, width: Int) {
    val file = File(directory, width.toString().padStart(64, '0') + ".png")
    val bitmap = Bitmap.createBitmap(width, width / 2, Bitmap.Config.ARGB_8888)
    file.outputStream().use { check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) }
    bitmap.recycle()
    val temp = File(directory, "index.tmp")
    temp.writeText(file.name)
    check(temp.renameTo(File(directory, artworkIndex(key))))
  }

  private fun next() = checkNotNull(images.poll(5, SECONDS))
  private fun notification(display: PlaybackDisplay) =
    Notification.Builder(context, PlaybackService.CHANNEL).apply {
      setSmallIcon(android.R.drawable.ic_media_play)
      display.applyCover(this)
    }.build()

  private val local = PlayingSong.from(JSONObject("""
    {"trackId":"local:1","track":{"title":"Song","artist":"Band"},
     "quality":{"assetId":"1","hash":"abc"}}
  """))

  @Test fun localMissPublishesBoundedBitmapWithoutUrisAndClearsOnChange() {
    assertTrue(artwork.change(local))
    assertEquals("asset:1:abc", fills.poll(5, SECONDS))
    assertFalse(artwork.change(local.copy()))
    release.countDown()
    val image = next()
    assertEquals(512, image.width)
    assertEquals(256, image.height)
    val display = PlaybackDisplay(local, image)
    val metadata = display.metadata(1234)
    assertSame(image, metadata.getBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART))
    assertNull(metadata.description.iconUri)
    assertNotNull(notification(display).getLargeIcon())
    val empty = PlaybackDisplay(PlayingSong.from(JSONObject()))
    assertTrue(artwork.change(empty.song))
    assertNull(empty.metadata(0).description.iconBitmap)
    assertNull(notification(empty).getLargeIcon())
  }

  @Test fun lateLocalResultCannotReplaceStationOrNextRadioSong() {
    val logo = "https://example.org/logo"
    val cover = "https://example.org/song"
    cache(logo, 64)
    artwork.change(local)
    assertEquals("asset:1:abc", fills.poll(5, SECONDS))
    val snapshot = JSONObject("""
      {"trackId":"radio:r","radioOccurrenceId":"first","track":{"artworkUrl":"$cover"},
       "queue":[{"provider":"radio","id":"radio:r","artworkUrl":"$logo"}]}
    """)
    assertTrue(artwork.change(PlayingSong.from(snapshot)))
    release.countDown()
    assertEquals(64, next().width)
    cache(cover, 128)
    assertEquals(128, next().width)
    assertFalse(artwork.change(PlayingSong.from(snapshot.put("position", 2))))
    snapshot.put("radioOccurrenceId", "second")
    snapshot.getJSONObject("track").put("artworkUrl", logo)
    assertTrue(artwork.change(PlayingSong.from(snapshot)))
    assertEquals(64, next().width)
    assertTrue(fills.isEmpty())
  }
}
