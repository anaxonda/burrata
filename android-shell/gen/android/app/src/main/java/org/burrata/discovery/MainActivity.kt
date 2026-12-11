package org.burrata.discovery

import android.os.Bundle
import android.system.Os
import androidx.activity.enableEdgeToEdge
import java.io.File
import java.util.zip.ZipInputStream

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    // The Rust side reads these (A1b diagnostics, later the engine data dirs).
    Os.setenv("BURRATA_FILES_DIR", filesDir.absolutePath, true)
    Os.setenv("BURRATA_NATIVE_LIB_DIR", applicationInfo.nativeLibraryDir, true)
    extractPythonBundle()
    super.onCreate(savedInstanceState)
  }

  /** Unpack assets/pybundle.zip (trimmed CPython stdlib + extension modules) once per bundle version. */
  private fun extractPythonBundle() {
    val names = assets.list("") ?: return
    if (!names.contains("pybundle.zip")) return
    val dest = File(filesDir, "py")
    val marker = File(filesDir, "py.version")
    val version = packageManager.getPackageInfo(packageName, 0).lastUpdateTime.toString()
    if (marker.exists() && marker.readText() == version && dest.isDirectory) return
    dest.deleteRecursively()
    dest.mkdirs()
    ZipInputStream(assets.open("pybundle.zip")).use { zin ->
      while (true) {
        val e = zin.nextEntry ?: break
        val out = File(dest, e.name)
        if (!out.canonicalPath.startsWith(dest.canonicalPath + File.separator)) continue
        if (e.isDirectory) out.mkdirs() else {
          out.parentFile?.mkdirs()
          out.outputStream().use { zin.copyTo(it) }
        }
      }
    }
    marker.writeText(version)
  }
}
