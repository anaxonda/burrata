package org.burrata.discovery

import org.junit.Assert.assertEquals
import org.junit.Test

class SafLibraryTest {
  private fun gone(permitted: Boolean, present: Boolean?) =
    SafLibrary.notFoundAnswer(permitted, present, "x").startsWith("ERR: DocumentMissing")

  @Test
  fun onlyAProviderThatLacksAPermittedDocumentReportsItMissing() {
    assertEquals(true, gone(true, false))
    // It has the document, or cannot say.
    assertEquals(false, gone(true, true))
    assertEquals(false, gone(true, null))
    // Lost access says nothing about the file.
    assertEquals(false, gone(false, false))
  }
}
