package org.burrata.discovery

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/**
 * Keeps Burrata playing with the screen off and gives it system media controls.
 *
 * The audio itself is played by the embedded daemon's native engine (Rust, AAudio) in this
 * process; this service is a thin client of that daemon's loopback API: it polls the playback
 * snapshot, mirrors it into a MediaSession + media notification (lock screen, headset buttons,
 * Bluetooth), and turns notification/lock-screen/headset/audio-focus events into
 * `playback_command` calls. It also holds a foreground-service slot and a partial wake lock
 * while playing or loading so Android does not freeze the process.
 */
class PlaybackService : Service() {
  private lateinit var thread: HandlerThread
  private lateinit var handler: Handler
  private lateinit var session: MediaSession
  private lateinit var audio: AudioManager
  private lateinit var notifications: NotificationManager
  private var wakeLock: PowerManager.WakeLock? = null
  private var focusRequest: AudioFocusRequest? = null
  private var hasFocus = false
  private var pausedByFocusLoss = false
  private var ducked = false
  private var volumeBeforeDuck = 1.0
  private lateinit var artwork: PlaybackArtwork
  private var durationMs = 0L
  @Volatile private var display: PlaybackDisplay? = null
  private var lastEntryId: String? = null
  private var duckedTo = -1.0
  private var lastStatus = ""
  /** Nothing plays and nothing is loading to play. */
  private var paused = true
  @Volatile private var playingNow = false
  private var hasTrack = false
  private var started = false
  private var lastActive = System.currentTimeMillis()
  private val wakeLease = WakeLease(LOADING_WAKE_MS)
  private val gate = PlaybackGate(LOADING_GIVE_UP_MS)
  private var lastSessionState: Pair<Int, Long>? = null
  private var busy = false
  @Volatile private var foregroundTypes = 0
  /** Android refused the dataSync type (daily allowance used up) until the app is opened again. */
  @Volatile private var dataSyncRefused = false
  private var busyCheckedAt = 0L

  private val poll = object : Runnable {
    override fun run() {
      try { refresh() } catch (e: Exception) { android.util.Log.w("burrata-svc", "refresh failed: ${e.javaClass.simpleName}") }
      handler.postDelayed(this, if (paused) 2000 else 1000)
    }
  }

  override fun onBind(intent: Intent?): IBinder? = null

  private external fun albumNetworkChanged()
  private val connectivity by lazy { getSystemService(android.net.ConnectivityManager::class.java) }
  private val albumNetwork = object : android.net.ConnectivityManager.NetworkCallback() {
    override fun onLost(network: android.net.Network) = albumNetworkChanged()
    override fun onAvailable(network: android.net.Network) = albumNetworkChanged()
    override fun onCapabilitiesChanged(network: android.net.Network, caps: android.net.NetworkCapabilities) = albumNetworkChanged()
  }

  override fun onCreate() {
    super.onCreate()
    runCatching { connectivity?.registerDefaultNetworkCallback(albumNetwork) }
    audio = getSystemService(Context.AUDIO_SERVICE) as AudioManager
    notifications = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
    notifications.createNotificationChannel(
      NotificationChannel(CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) }
    )
    thread = HandlerThread("burrata-playback").also { it.start() }
    handler = Handler(thread.looper)
    artwork = PlaybackArtwork(File(filesDir, "data/artwork"), handler, ::fillAsset) { image ->
      display = display?.copy(cover = image)
      try {
        publishMetadata()
        notifications.notify(NOTIFICATION_ID, buildNotification())
      } catch (_: Exception) {}
    }
    session = MediaSession(this, "Burrata").apply {
      setCallback(object : MediaSession.Callback() {
        override fun onPlay() = user("resume")
        override fun onPause() = user("pause")
        override fun onStop() = user("stop")
        override fun onSkipToNext() = user("next")
        override fun onSkipToPrevious() = user("previous")
        override fun onSeekTo(pos: Long) = command("seek", JSONObject().put("position", pos / 1000.0).put("expectedEntryId", lastEntryId))
      })
      isActive = true
    }
    wakeLock = (getSystemService(Context.POWER_SERVICE) as PowerManager)
      .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "burrata:playback").apply { setReferenceCounted(false) }
    startAsForeground(buildNotification())
    registerReceiver(noisy, android.content.IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    handler.post(poll)
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    // Opening the app resets Android's data-sync allowance. Every start must also end in the foreground.
    if (intent?.action == null) dataSyncRefused = false
    startAsForeground(buildNotification())
    when (intent?.action) {
      ACTION_PLAY_PAUSE -> user(if (paused) "resume" else "pause")
      ACTION_NEXT -> user("next")
      ACTION_PREVIOUS -> user("previous")
    }
    // Not sticky: a restart without the Activity has no live daemon generation to talk to.
    return START_NOT_STICKY
  }

  /**
   * Android 15+: a dataSync foreground service may run 6 hours a day in the background. It must stop within
   * seconds of this call or the app is crashed. The type is only held while sharing or downloading with
   * nothing playing (see [ForegroundTypes]), so music is not stopped by this.
   */
  override fun onTimeout(startId: Int, fgsType: Int) {
    dataSyncRefused = true
    // So the poll loop, until the service is destroyed, does not put it back in the foreground.
    foregroundTypes = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
    stopForeground(STOP_FOREGROUND_REMOVE)
    stopSelf()
  }

  /** Swiped away from recents: keep playing (and sharing/downloading) like any music app; otherwise stop. */
  override fun onTaskRemoved(rootIntent: Intent?) {
    super.onTaskRemoved(rootIntent)
    if (!playingNow && !busy) stopSelf()
  }

  override fun onDestroy() {
    runCatching { connectivity?.unregisterNetworkCallback(albumNetwork) }
    // Without an activity nothing else holds this process: end it so no idle daemon lingers.
    if (!MainActivity.alive) { Handler(Looper.getMainLooper()).postDelayed({ android.os.Process.killProcess(android.os.Process.myPid()) }, 500) }
    artwork.close()
    display = null
    handler.removeCallbacksAndMessages(null)
    thread.quitSafely()
    try { unregisterReceiver(noisy) } catch (_: Exception) {}
    abandonFocus()
    wakeLock?.takeIf { it.isHeld }?.release()
    session.isActive = false
    session.release()
    super.onDestroy()
  }

  // ---- daemon API (loopback, bearer token from the discovery file) ----

  private fun discovery(readOnly: Boolean = false): Pair<String, String>? {
    val f = File(filesDir, if (readOnly) "data/automation-read.json" else "data/automation.json")
    if (!f.isFile) return null
    // Only a discovery file written by THIS process generation is trusted: after process death
    // the old file names a dead port (possibly now owned by something else) and its bearer
    // must never be sent anywhere.
    val processStart = System.currentTimeMillis() -
      (android.os.SystemClock.elapsedRealtime() - android.os.Process.getStartElapsedRealtime())
    if (f.lastModified() < processStart - 2000) return null
    val j = JSONObject(f.readText())
    // The discovery file's url carries a path ("/automation"); the API lives at the origin.
    val u = URL(j.getString("url"))
    return "${u.protocol}://${u.host}:${u.port}" to j.getString("token")
  }

  // Same registered-asset reader as the page, including granted folders. The read-only
  // listener credential cannot fill an online URL. Never follow redirects with it.
  private fun fillAsset(key: String) {
    val (base, token) = discovery(readOnly = true) ?: return
    val url = URL("$base/v1/assets/artwork?key=${android.net.Uri.encode(key)}")
    if (url.protocol != "http" || url.host !in setOf("127.0.0.1", "[::1]", "::1")) return
    val conn = url.openConnection(java.net.Proxy.NO_PROXY) as HttpURLConnection
    try {
      conn.instanceFollowRedirects = false
      conn.connectTimeout = 2000
      conn.readTimeout = 8000
      conn.setRequestProperty("Authorization", "Bearer $token")
      // The cache write finishes before the daemon sends headers.
      conn.responseCode
    } finally {
      conn.disconnect()
    }
  }

  private fun call(name: String, args: JSONObject = JSONObject()): JSONObject? {
    val (base, token) = discovery() ?: return null
    val conn = URL("$base/v1/call").openConnection() as HttpURLConnection
    return try {
      conn.requestMethod = "POST"
      conn.connectTimeout = 2000
      conn.readTimeout = 8000
      conn.doOutput = true
      conn.setRequestProperty("Authorization", "Bearer $token")
      conn.setRequestProperty("Content-Type", "application/json")
      conn.outputStream.use { it.write(JSONObject().put("name", name).put("arguments", args).toString().toByteArray()) }
      val text = (if (conn.responseCode < 400) conn.inputStream else conn.errorStream)?.bufferedReader()?.readText() ?: return null
      val root = JSONObject(text)
      root.optJSONObject("structuredContent")?.optJSONObject("result") ?: root.optJSONObject("result")
    } finally {
      conn.disconnect()
    }
  }

  /** A deliberate user action (notification, lock screen, headset): it always wins over a pending focus resume. */
  private fun user(action: String) {
    handler.post {
      pausedByFocusLoss = false
      if (action == "resume") {
        // An audible start needs audio focus first; without it nothing is started.
        requestFocus()
        if (!hasFocus) return@post
      }
      try {
        call("playback_command", JSONObject().put("command", JSONObject().put("action", action)))
        // An earlier refusal is not for what the user starts now.
        if (action != "pause" && action != "stop") gate.reset()
        refresh()
      } catch (_: Exception) {}
    }
  }

  private val noisy = object : android.content.BroadcastReceiver() {
    override fun onReceive(c: Context?, i: Intent?) {
      // Headphones unplugged / BT route lost: pause, and never auto-resume on the speaker.
      handler.post { pausedByFocusLoss = false }
      command("pause")
    }
  }

  private fun command(action: String, extra: JSONObject = JSONObject()) {
    handler.post {
      try {
        call("playback_command", JSONObject().put("command", extra.put("action", action)))
        refresh()
      } catch (_: Exception) {}
    }
  }

  // ---- state mirror ----

  private fun refresh() {
    // The current track is returned separately from the queue page.
    val snap = call("playback_state", JSONObject().put("limit", 1)) ?: return
    val track = snap.optJSONObject("track")
    val status = snap.optString("status")
    val trackId = snap.optString("trackId", "")
    lastEntryId = snap.optString("entryId", "").ifEmpty { null }
    val wanted = PlaybackIntent.wanted(status, snap.optBoolean("playWhenReady", false))
    // The clock also counts sleep, so a doze does not extend the loading time.
    val trace = snap.optJSONObject("diagnostics")
    // Only the user's own Play carries the time of the tap.
    val start = if (trace == null || trace.isNull("clientStartedAtMs")) "" else trace.optString("operationId", "")
    val playing = gate.allows(wanted, status, android.os.SystemClock.elapsedRealtime(), { requestFocus(); hasFocus }, start)
    if (wanted && !playing) {
      // No audio focus, or loading that never ends: a pause, which the user can resume. The next poll sees it.
      // Only for the playback of this snapshot, never for one the user started since.
      try {
        val pause = JSONObject().put("action", "pause").put("expectedGeneration", snap.getLong("generation"))
        call("playback_command", JSONObject().put("command", pause))
          ?.let { gate.answered(it.optString("status"), it.optBoolean("playWhenReady", false)) }
      } catch (_: Exception) {}
    }
    paused = !playing
    hasTrack = track != null
    val positionMs = (snap.optDouble("position", 0.0) * 1000).toLong()
    durationMs = (snap.optDouble("duration", 0.0) * 1000).toLong()
    if (!paused) lastActive = System.currentTimeMillis()
    // Sharing on the network or a running download also keeps this foreground service (and so the
    // process) alive; checked every ~10 s.
    val nowMs = System.currentTimeMillis()
    if (nowMs - busyCheckedAt > 10_000) {
      busyCheckedAt = nowMs
      busy = try { sharingOrDownloading() } catch (_: Exception) { busy }
    }
    if (busy) lastActive = nowMs

    val song = PlayingSong.from(snap)
    val changed = artwork.change(song)
    if (changed) {
      // Drop the previous bitmap immediately. Android may still hold it, so let GC reclaim it.
      display = PlaybackDisplay(song)
      publishMetadata()
    }
    playingNow = playing
    val state = when {
      playing && status != "playing" -> PlaybackState.STATE_BUFFERING
      playing -> PlaybackState.STATE_PLAYING
      hasTrack -> PlaybackState.STATE_PAUSED
      else -> PlaybackState.STATE_NONE
    }
    val sessionState = state to positionMs
    if (state == PlaybackState.STATE_PLAYING || sessionState != lastSessionState) {
      session.setPlaybackState(
        PlaybackState.Builder()
          .setActions(
            PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE or
              PlaybackState.ACTION_SKIP_TO_NEXT or PlaybackState.ACTION_SKIP_TO_PREVIOUS or PlaybackState.ACTION_SEEK_TO or
              PlaybackState.ACTION_STOP
          )
          .setState(state, positionMs, if (state == PlaybackState.STATE_PLAYING) 1f else 0f)
          .build()
      )
      lastSessionState = sessionState
    }
    if (playing) {
      // Lease only, see [WakeLease]. The clock also counts sleep, so a doze does not extend the loading time.
      if (wakeLease.renew(true, status, positionMs, android.os.SystemClock.elapsedRealtime())) wakeLock?.acquire(WAKE_LEASE_MS)
    } else {
      wakeLease.renew(false, status, positionMs, 0)
      if (wakeLock?.isHeld == true) wakeLock?.release()
      if (!pausedByFocusLoss) abandonFocus()
    }
    if (Build.VERSION.SDK_INT >= 29 && foregroundTypes != ForegroundTypes.wanted(playing, busy && !dataSyncRefused)) {
      startAsForeground(buildNotification())
    }
    val key = "$status|$trackId|$paused"
    if (changed || key != lastStatus) {
      lastStatus = key
      notifications.notify(NOTIFICATION_ID, buildNotification())
    }
    // Idle for a long time: let the process go (the app reopens it).
    if (!playing && System.currentTimeMillis() - lastActive > 30 * 60 * 1000) stopSelf()
  }

  private fun sharingOrDownloading(): Boolean {
    if (call("get_network_share")?.optBoolean("running", false) == true) return true
    // One count query on the server (running downloads and analyses, or playback in progress), never the
    // download history: this runs every ten seconds for as long as the service lives.
    return call("get_app_status")?.optBoolean("busy", false) == true
  }

  // ---- audio focus ----

  private fun requestFocus() {
    if (hasFocus) return
    val req = focusRequest ?: AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
      .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
      .setOnAudioFocusChangeListener { change -> handler.post { onFocus(change) } }
      .build().also { focusRequest = it }
    hasFocus = audio.requestAudioFocus(req) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
  }

  private fun abandonFocus() {
    focusRequest?.let { audio.abandonAudioFocusRequest(it) }
    hasFocus = false
  }

  private fun onFocus(change: Int) {
    when (change) {
      AudioManager.AUDIOFOCUS_LOSS -> { hasFocus = false; pausedByFocusLoss = false; ducked = false; command("pause") }
      AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> { if (!paused) { pausedByFocusLoss = true; command("pause") } }
      AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
        if (!paused && !ducked) {
          ducked = true
          volumeBeforeDuck = call("get_playback_snapshot")?.optDouble("volume", 1.0) ?: 1.0
          duckedTo = volumeBeforeDuck * 0.3
          command("volume", JSONObject().put("volume", duckedTo))
        }
      }
      AudioManager.AUDIOFOCUS_GAIN -> {
        hasFocus = true
        if (ducked) {
          ducked = false
          // Restore only if the user did not change the volume while it was ducked.
          val now = call("get_playback_snapshot")?.optDouble("volume", duckedTo) ?: duckedTo
          if (kotlin.math.abs(now - duckedTo) < 0.01) command("volume", JSONObject().put("volume", volumeBeforeDuck))
        }
        if (pausedByFocusLoss) { pausedByFocusLoss = false; command("resume") }
      }
    }
  }

  // ---- notification ----

  private fun action(label: String, icon: Int, intentAction: String): Notification.Action {
    val pi = PendingIntent.getService(
      this, intentAction.hashCode(), Intent(this, PlaybackService::class.java).setAction(intentAction),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    return Notification.Action.Builder(Icon.createWithResource(this, icon), label, pi).build()
  }

  private fun publishMetadata() {
    val item = display ?: return
    session.setMetadata(item.metadata(durationMs))
  }

  private fun buildNotification(): Notification {
    val item = display
    val title = item?.song?.title.orEmpty()
    val artist = item?.song?.artist.orEmpty()
    val open = PendingIntent.getActivity(
      this, 0, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    val b = Notification.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_burrata)
      .setContentTitle(if (title.isEmpty()) "Burrata" else title)
      .setContentText(if (title.isEmpty()) (if (busy) "Sharing or downloading" else "Nothing playing") else artist)
      .setContentIntent(open)
      .setOnlyAlertOnce(true)
      .setOngoing(!paused)
      .setVisibility(Notification.VISIBILITY_PUBLIC)
      .setCategory(Notification.CATEGORY_TRANSPORT)
    item?.applyCover(b)
    if (hasTrack) {
      b.addAction(action("Previous", android.R.drawable.ic_media_previous, ACTION_PREVIOUS))
      b.addAction(
        if (paused) action("Play", android.R.drawable.ic_media_play, ACTION_PLAY_PAUSE)
        else action("Pause", android.R.drawable.ic_media_pause, ACTION_PLAY_PAUSE)
      )
      b.addAction(action("Next", android.R.drawable.ic_media_next, ACTION_NEXT))
      b.setStyle(Notification.MediaStyle().setMediaSession(session.sessionToken).setShowActionsInCompactView(0, 1, 2))
    }
    return b.build()
  }

  private fun startAsForeground(n: Notification) {
    try {
      if (Build.VERSION.SDK_INT >= 29) {
        val types = ForegroundTypes.wanted(playingNow, busy && !dataSyncRefused)
        try {
          startForeground(NOTIFICATION_ID, n, types)
          foregroundTypes = types
        } catch (e: Exception) {
          if (types == ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK) throw e
          dataSyncRefused = true
          startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
          foregroundTypes = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
        }
      } else startForeground(NOTIFICATION_ID, n)
      started = true
    } catch (e: Exception) {
      android.util.Log.w("burrata-svc", "not in the foreground: ${e.javaClass.simpleName}")
    }
  }

  companion object {
    const val CHANNEL = "playback"
    const val NOTIFICATION_ID = 7438
    const val WAKE_LEASE_MS = 2 * 60 * 1000L
    const val LOADING_WAKE_MS = 3 * 60 * 1000L
    const val LOADING_GIVE_UP_MS = 10 * 60 * 1000L
    const val ACTION_PLAY_PAUSE = "org.burrata.discovery.PLAY_PAUSE"
    const val ACTION_NEXT = "org.burrata.discovery.NEXT"
    const val ACTION_PREVIOUS = "org.burrata.discovery.PREVIOUS"
  }
}
