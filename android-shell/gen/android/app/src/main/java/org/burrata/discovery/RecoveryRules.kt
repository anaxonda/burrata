package org.burrata.discovery

import android.content.pm.ServiceInfo

/** Which foreground service types the playback service holds right now. */
object ForegroundTypes {
  /**
   * Media playback always. Data sync only while sharing or downloading with nothing playing: Android limits
   * it to 6 hours a day, and playback alone already keeps the process alive.
   */
  fun wanted(playing: Boolean, busy: Boolean): Int =
    if (busy && !playing) {
      ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
    } else ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
}

/** What a daemon playback snapshot means for the service. */
object PlaybackIntent {
  /**
   * Sound is playing, or will as soon as loading ends. The snapshot's own "paused" is also true while loading, so
   * the daemon says separately ([playWhenReady]) whether the user wants the loading song to play.
   */
  fun wanted(status: String, playWhenReady: Boolean): Boolean = when (status) {
    "playing" -> true
    "resolving", "buffering" -> playWhenReady
    else -> false
  }
}

/**
 * When to renew the CPU lease. While playing: only while the position advances, so a stalled daemon cannot pin the
 * CPU. While loading there is no position: for at most [loadingLimitMs] since sound was last heard, however many
 * songs or connections are tried, so loading that never ends cannot either.
 */
class WakeLease(private val loadingLimitMs: Long) {
  private var lastPositionMs = -1L
  private var loadingSince = -1L

  fun renew(wanted: Boolean, status: String, positionMs: Long, nowMs: Long): Boolean {
    if (!wanted) {
      loadingSince = -1L
      return false
    }
    if (status == "playing") {
      if (positionMs == lastPositionMs) return false
      lastPositionMs = positionMs
      loadingSince = -1L
      return true
    }
    if (loadingSince < 0) loadingSince = nowMs
    return nowMs - loadingSince < loadingLimitMs
  }
}

/**
 * Whether playback that is wanted may go on. Without audio focus it may not: focus is asked for once per start, not on
 * every poll. Loading may not go on for longer than [loadingLimitMs] since sound was last heard, however many songs
 * or connections are tried. A refusal holds until [reset] or until playback is no longer wanted, so the next start,
 * the user's Play, gets a new chance. That Play may come before a poll saw the pause: a new [allows] start says so.
 */
class PlaybackGate(private val loadingLimitMs: Long) {
  private var loadingSince = -1L
  private var refused = false
  private var lastStart = ""

  /** [start] names the user's latest Play when it is known; the engine's own retries and skips have none. */
  fun allows(wanted: Boolean, status: String, nowMs: Long, requestFocus: () -> Boolean, start: String = ""): Boolean {
    if (start.isNotEmpty() && start != lastStart) {
      lastStart = start
      reset()
    }
    if (!wanted) {
      reset()
      return false
    }
    if (refused) return false
    if (status == "playing") loadingSince = -1L
    else if (loadingSince < 0) loadingSince = nowMs
    refused = loadingSince >= 0 && nowMs - loadingSince >= loadingLimitMs || !requestFocus()
    return !refused
  }

  /** The engine's answer to the pause. It changes nothing when another generation plays by now: still refused then. */
  fun answered(status: String, playWhenReady: Boolean) {
    if (!PlaybackIntent.wanted(status, playWhenReady)) reset()
  }

  /** The refused playback was paused; what comes next is a new start. */
  fun reset() {
    loadingSince = -1L
    refused = false
  }
}

/** At most [limit] restarts within [windowMs]. */
class RestartBudget(private val limit: Int, private val windowMs: Long) {
  private val times = ArrayDeque<Long>()

  @Synchronized fun allow(nowMs: Long): Boolean {
    while (times.isNotEmpty() && nowMs - times.first() >= windowMs) times.removeFirst()
    if (times.size >= limit) return false
    times.addLast(nowMs)
    return true
  }
}

/** Process death and foreground permission can arrive in either order. */
class RestoreRelaunch(private val launch: () -> Unit) {
  private var visible = false
  private var closed = false
  private var attempted = false

  fun visible(value: Boolean) { visible = value; tryLaunch() }
  fun closed() { closed = true; tryLaunch() }

  private fun tryLaunch() {
    if (!visible || !closed || attempted) return
    attempted = true
    // Keep the completion page if Android refuses the launch.
    runCatching(launch)
  }
}
