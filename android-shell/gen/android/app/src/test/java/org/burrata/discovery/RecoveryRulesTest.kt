package org.burrata.discovery

import android.content.pm.ServiceInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RecoveryRulesTest {
  private val media = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
  private val both = media or ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC

  @Test fun dataSyncOnlyWhileBusyWithNothingPlaying() {
    assertEquals(media, ForegroundTypes.wanted(playing = false, busy = false))
    assertEquals(media, ForegroundTypes.wanted(playing = true, busy = false))
    assertEquals(media, ForegroundTypes.wanted(playing = true, busy = true))
    assertEquals(both, ForegroundTypes.wanted(playing = false, busy = true))
  }

  @Test fun loadingToPlayCountsAsPlayingButAPauseDoesNot() {
    for (status in listOf("resolving", "buffering")) {
      assertTrue(status, PlaybackIntent.wanted(status, playWhenReady = true))
      // A seek while paused loads too.
      assertFalse(status, PlaybackIntent.wanted(status, playWhenReady = false))
    }
    assertTrue(PlaybackIntent.wanted("playing", playWhenReady = true))
    for (status in listOf("paused", "idle", "stopped", "ended", "failed", "")) {
      assertFalse(status, PlaybackIntent.wanted(status, playWhenReady = true))
    }
  }

  @Test fun loadingKeepsTheCpuOnlyForALimitedTime() {
    val lease = WakeLease(loadingLimitMs = 1000)
    assertTrue(lease.renew(true, "resolving", 0, 100))
    assertTrue(lease.renew(true, "buffering", 0, 1099))
    assertFalse(lease.renew(true, "buffering", 0, 1100))
    // Skipping from one song that does not load to the next does not start over.
    assertFalse(lease.renew(true, "resolving", 0, 5000))
    // Sound does, and so does a pause.
    assertTrue(lease.renew(true, "playing", 10, 6000))
    assertTrue(lease.renew(true, "buffering", 10, 6500))
    assertFalse(lease.renew(true, "buffering", 10, 7500))
    assertFalse(lease.renew(false, "paused", 10, 7600))
    assertTrue(lease.renew(true, "resolving", 10, 9000))
  }

  @Test fun playingKeepsTheCpuOnlyWhileThePositionMoves() {
    val lease = WakeLease(loadingLimitMs = 1000)
    assertTrue(lease.renew(true, "playing", 10, 0))
    assertFalse(lease.renew(true, "playing", 10, 1))
    assertTrue(lease.renew(true, "playing", 20, 2))
    assertFalse(lease.renew(false, "failed", 20, 3))
  }

  @Test fun restartsAreLimitedPerWindow() {
    val budget = RestartBudget(limit = 2, windowMs = 1000)
    assertTrue(budget.allow(0))
    assertTrue(budget.allow(10))
    assertFalse(budget.allow(20))
    assertTrue(budget.allow(1000))
  }
}
