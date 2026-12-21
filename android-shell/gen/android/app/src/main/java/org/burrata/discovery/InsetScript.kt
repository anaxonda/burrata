package org.burrata.discovery

import java.util.Locale

/** Pure helpers for handing the native window insets to the page as CSS variables. */
object InsetScript {
  /** Pixels to CSS px (dp), clamped at 0 and rounded to two decimals; a bad density counts as 1. */
  fun cssPx(px: Int, density: Float): String {
    val d = if (density > 0f) density else 1f
    val v = Math.round(Math.max(px, 0) / d * 100f) / 100f
    return if (v == v.toLong().toFloat()) "${v.toLong()}px" else String.format(Locale.US, "%.2fpx", v)
  }

  /** JS that sets --android-inset-top/right/bottom/left on the document element (safe before first paint). */
  fun build(top: Int, right: Int, bottom: Int, left: Int, density: Float): String =
    "(function(){var s=document.documentElement.style;" +
      "s.setProperty('--android-inset-top','${cssPx(top, density)}');" +
      "s.setProperty('--android-inset-right','${cssPx(right, density)}');" +
      "s.setProperty('--android-inset-bottom','${cssPx(bottom, density)}');" +
      "s.setProperty('--android-inset-left','${cssPx(left, density)}');})();"
}
