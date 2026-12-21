package org.burrata.discovery

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class InsetScriptTest {
  @Test fun convertsDevicePixelsToCssPixels() {
    assertEquals("39px", InsetScript.cssPx(117, 3f))
    assertEquals("38.67px", InsetScript.cssPx(116, 3f))
  }

  @Test fun clampsNegativeAndBadDensity() {
    assertEquals("0px", InsetScript.cssPx(-5, 3f))
    assertEquals("10px", InsetScript.cssPx(10, 0f))
  }

  @Test fun buildsAllFourVariables() {
    val js = InsetScript.build(116, 0, 0, 0, 3f)
    assertTrue(js.contains("'--android-inset-top','38.67px'"))
    assertTrue(js.contains("'--android-inset-right','0px'"))
    assertTrue(js.contains("'--android-inset-bottom','0px'"))
    assertTrue(js.contains("'--android-inset-left','0px'"))
  }
}
