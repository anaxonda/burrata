package org.burrata.discovery

/** Largest text the page may hand over in one save (UTF-8 bytes). */
internal const val MAX_TEXT_FILE_BYTES = 16 * 1024 * 1024

private const val MAX_NAME = 120

/** A plain document name: no path, no control or reserved characters, not hidden, and short enough for any provider. */
internal fun safeFileName(name: String): String {
  val clean = name.map { if (it.isISOControl() || it in "\\/:*?\"<>|") '_' else it }
    .joinToString("").trim().trimStart('.').trim()
  if (clean.isEmpty()) return "file.txt"
  if (clean.length <= MAX_NAME) return clean
  val extension = clean.substringAfterLast('.', "")
  val suffix = if (extension.isEmpty() || extension.length > 10) "" else ".$extension"
  var stem = clean.dropLast(suffix.length).take(MAX_NAME - suffix.length)
  if (stem.last().isHighSurrogate()) stem = stem.dropLast(1)
  return stem + suffix
}
