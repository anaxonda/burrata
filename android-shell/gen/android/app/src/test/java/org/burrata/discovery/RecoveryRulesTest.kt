package org.burrata.discovery

import android.content.pm.ServiceInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RecoveryRulesTest {
  @Test fun restoreWaitsForColdStartAndForegroundAndSurvivesDeniedLaunch() {
    for (alreadyClosed in listOf(true, false)) {
      var attempts = 0
      val restart = RestoreRelaunch { attempts++; throw SecurityException() }
      if (alreadyClosed) restart.closed() else restart.visible(true)
      assertEquals(0, attempts)
      if (alreadyClosed) restart.visible(true) else restart.closed()
      restart.visible(false)
      restart.visible(true)
      assertEquals(1, attempts)
    }
  }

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

  @Test fun playbackWithoutAudioFocusIsRefusedAndAskedForOncePerStart() {
    for (status in listOf("resolving", "playing")) {
      val gate = PlaybackGate(loadingLimitMs = 1000)
      var asked = 0
      var granted = false
      val focus = { asked++; granted }
      assertFalse(status, gate.allows(true, status, 0, focus))
      // The pause has not arrived yet, or could not be sent: still refused, not asked again.
      assertFalse(status, gate.allows(true, "playing", 1, focus))
      assertFalse(status, gate.allows(true, "playing", 2, focus))
      assertEquals(1, asked)
      // Paused, then started again by the user.
      assertFalse(status, gate.allows(false, "paused", 3, focus))
      assertEquals(1, asked)
      granted = true
      assertTrue(status, gate.allows(true, status, 4, focus))
      assertEquals(2, asked)
      // Started again before a poll saw the pause.
      granted = false
      assertFalse(status, gate.allows(true, status, 5, focus))
      gate.reset()
      granted = true
      assertTrue(status, gate.allows(true, status, 6, focus))
    }
  }

  @Test fun loadingWithoutSoundIsGivenUp() {
    val gate = PlaybackGate(loadingLimitMs = 1000)
    var held = false
    val focus = { held = true; true }
    // Other songs and connections in between do not start the time over.
    assertTrue(gate.allows(true, "resolving", 100, focus))
    assertTrue(gate.allows(true, "buffering", 600, focus))
    assertTrue(gate.allows(true, "resolving", 1099, focus))
    held = false
    assertFalse(gate.allows(true, "buffering", 1100, focus))
    assertFalse(gate.allows(true, "resolving", 9000, focus))
    assertFalse("focus is not taken again", held)
    // The user's next Play gets the whole time again; sound does too.
    assertFalse(gate.allows(false, "paused", 9100, focus))
    assertTrue(gate.allows(true, "buffering", 9200, focus))
    assertTrue(gate.allows(true, "playing", 10_100, focus))
    assertTrue(gate.allows(true, "buffering", 10_300, focus))
    assertTrue(gate.allows(true, "buffering", 11_200, focus))
    assertFalse(gate.allows(true, "buffering", 11_300, focus))
  }

  @Test fun aRefusalIsNotForAPlayTheUserStartedSince() {
    val gate = PlaybackGate(loadingLimitMs = 1000)
    var granted = false
    val focus = { granted }
    assertFalse(gate.allows(true, "resolving", 0, focus, "a"))
    // The engine answers that another generation plays by now, and the engine's own retry has no start of its own.
    gate.answered("resolving", playWhenReady = true)
    granted = true
    assertFalse(gate.allows(true, "resolving", 1, focus, "a"))
    assertFalse(gate.allows(true, "resolving", 2, focus))
    // The user's Play is new, also when the pause's answer was lost.
    assertTrue(gate.allows(true, "resolving", 3, focus, "b"))
    // Loading time runs on across retries and skips, but starts over for the user's Play.
    assertTrue(gate.allows(true, "buffering", 900, focus, "b"))
    assertFalse(gate.allows(true, "resolving", 1100, focus))
    assertTrue(gate.allows(true, "resolving", 1200, focus, "c"))
    assertTrue(gate.allows(true, "resolving", 2100, focus, "c"))
    assertFalse(gate.allows(true, "resolving", 2200, focus, "c"))
    // Paused as asked: the next start is new.
    gate.answered("paused", playWhenReady = false)
    assertTrue(gate.allows(true, "resolving", 2300, focus, "c"))
  }

  @Test fun restartsAreLimitedPerWindow() {
    val budget = RestartBudget(limit = 2, windowMs = 1000)
    assertTrue(budget.allow(0))
    assertTrue(budget.allow(10))
    assertFalse(budget.allow(20))
    assertTrue(budget.allow(1000))
  }
}
