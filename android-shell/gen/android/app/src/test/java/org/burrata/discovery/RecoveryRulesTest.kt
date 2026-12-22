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

  @Test fun restartsAreLimitedPerWindow() {
    val budget = RestartBudget(limit = 2, windowMs = 1000)
    assertTrue(budget.allow(0))
    assertTrue(budget.allow(10))
    assertFalse(budget.allow(20))
    assertTrue(budget.allow(1000))
  }
}
