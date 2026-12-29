package org.burrata.discovery

import android.app.Notification
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.MediaMetadata
import android.os.FileObserver
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import java.io.File
import java.nio.file.Files
import java.security.MessageDigest
import org.json.JSONObject

private fun JSONObject?.text(key: String): String? =
  if (this == null || isNull(key)) null else optString(key).takeIf { it.isNotBlank() }

private fun JSONObject?.coverUrl() = text("artworkUrl")?.takeIf {
  it.startsWith("https://") || it.startsWith("http://")
}

internal data class PlayingSong(
  val id: String?, val occurrence: String?, val title: String, val artist: String,
  val asset: String?, val url: String?, val logo: String?
) {
  companion object {
    fun from(snapshot: JSONObject): PlayingSong {
      val track = snapshot.optJSONObject("track")
      val quality = snapshot.optJSONObject("quality")
      val id = quality.text("assetId")
      val hash = quality.text("hash")
      // The engine overlays radio metadata on track. The original queue row
      // can still supply a cached station logo while the song cover arrives.
      val station = snapshot.optJSONArray("queue")?.optJSONObject(0)?.takeIf {
        track != null && it.text("provider") == "radio" && it.text("id") == snapshot.text("trackId")
      }
      val url = track.coverUrl()
      return PlayingSong(
        snapshot.text("trackId"), snapshot.text("radioOccurrenceId"),
        track.text("title").orEmpty(), track.text("artist").orEmpty(),
        if (track != null && id != null && hash != null) "asset:$id:$hash" else null,
        url, station.coverUrl()?.takeUnless { it == url }
      )
    }
  }
}

internal data class PlaybackDisplay(val song: PlayingSong, val cover: Bitmap? = null) {
  fun metadata(durationMs: Long): MediaMetadata {
    val builder = MediaMetadata.Builder()
      .putString(MediaMetadata.METADATA_KEY_TITLE, song.title)
      .putString(MediaMetadata.METADATA_KEY_ARTIST, song.artist)
      .putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
    cover?.let { builder.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, it) }
    return builder.build()
  }

  fun applyCover(builder: Notification.Builder) {
    cover?.let { builder.setLargeIcon(it) }
  }
}

/** The daemon atomically renames the lookup record after writing the image. */
internal fun artworkIndex(key: String): String =
  MessageDigest.getInstance("SHA-256").digest(key.toByteArray()).joinToString("") { "%02x".format(it) } + ".lookup"

private val imageName = Regex("[0-9a-f]{64}\\.(jpg|png|webp)")

internal fun cachedArtwork(directory: File, index: String): File? {
  val record = File(directory, index)
  if (Files.isSymbolicLink(directory.toPath()) || Files.isSymbolicLink(record.toPath()) ||
    !record.isFile || record.length() !in 1L..80L) return null
  val name = record.readText()
  if (!imageName.matches(name)) return null
  return File(directory, name).takeIf {
    !Files.isSymbolicLink(it.toPath()) && it.isFile && it.length() in 1L..8388608L
  }
}

internal fun decodeArtwork(file: File): Bitmap =
  ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
    val (w, h) = info.size.run { width to height }
    val edge = maxOf(w, h)
    if (edge > 512) {
      fun scaled(n: Int) = maxOf(1, (512L * n / edge).toInt())
      decoder.setTargetSize(scaled(w), scaled(h))
    }
  }

/** One decode at a time, independent of the audio focus and transport handler. */
internal class PlaybackArtwork(
  private val directory: File,
  private val owner: Handler,
  private val fillAsset: (String) -> Unit,
  private val publish: (Bitmap) -> Unit
) {
  private val thread = HandlerThread("burrata-cover", Process.THREAD_PRIORITY_BACKGROUND).apply { start() }
  private val worker = Handler(thread.looper)
  @Volatile private var current: PlayingSong? = null
  private var closed = false
  private var observer: FileObserver? = null // worker only

  // Each change gets a fresh object, including A -> B -> A.
  @Synchronized fun change(song: PlayingSong): Boolean {
    if (closed || current == song) return false
    current = song
    worker.removeCallbacksAndMessages(null)
    worker.post {
      stopWatching()
      try {
        val local = song.asset?.let { key ->
          val index = artworkIndex(key)
          cachedArtwork(directory, index) ?: run {
            try { fillAsset(key) } catch (_: Exception) { /* Try cached URL below. */ }
            cachedArtwork(directory, index)
          }
        }
        if (current !== song) return@post
        if (local != null && deliver(song, local)) return@post
        if (current !== song) return@post
        val index = artworkIndex(song.url ?: song.logo ?: return@post)
        val fallback = if (song.url != null) song.logo?.let(::artworkIndex) else null
        directory.mkdirs()
        // Subscribe before checking so a concurrent player cache fill cannot be missed.
        observer = object : FileObserver(directory, FileObserver.MOVED_TO) {
          override fun onEvent(event: Int, path: String?) {
            if (path != null && (path == index || path == fallback)) worker.post {
              if (observer === this && current === song) readOnline(song, path, path == index)
            }
          }
        }.also { it.startWatching() }
        if (!readOnline(song, index, true) && fallback != null) readOnline(song, fallback, false)
      } catch (_: Exception) { stopWatching() }
    }
    return true
  }

  private fun readOnline(song: PlayingSong, index: String, primary: Boolean): Boolean {
    val file = try { cachedArtwork(directory, index) } catch (_: Exception) { null } ?: return false
    if (!deliver(song, file)) return false
    if (primary) stopWatching()
    return true
  }

  private fun deliver(song: PlayingSong, file: File): Boolean {
    val image = try { decodeArtwork(file) } catch (_: Exception) { return false }
    val posted = owner.post {
      if (current === song) publish(image) else image.recycle()
    }
    if (!posted) image.recycle()
    return true
  }

  private fun stopWatching() {
    observer?.stopWatching()
    observer = null
  }

  @Synchronized fun close() {
    closed = true
    current = null
    worker.removeCallbacksAndMessages(null)
    worker.post { stopWatching() }
    thread.quitSafely()
  }
}
