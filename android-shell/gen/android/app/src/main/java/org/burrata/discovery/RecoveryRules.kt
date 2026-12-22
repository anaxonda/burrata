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
