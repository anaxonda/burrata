package org.burrata.discovery

import android.os.Bundle
import android.system.Os
import android.view.View
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.io.File
import java.util.zip.ZipInputStream

class MainActivity : TauriActivity() {
  override fun onResume() {
    super.onResume()
    // The service is not sticky and stops itself when idle: (re)start it whenever the UI is shown.
    try {
      startForegroundService(android.content.Intent(this, PlaybackService::class.java))
    } catch (e: Exception) {
      android.util.Log.w("burrata", "playback service not started: ${e.javaClass.simpleName}")
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    val bg = 0xFF101412.toInt() // Burrata background, shown behind the system bars
    enableEdgeToEdge(SystemBarStyle.dark(bg), SystemBarStyle.dark(bg))
    // The Rust side reads these (A1b diagnostics, later the engine data dirs).
    Os.setenv("BURRATA_FILES_DIR", filesDir.absolutePath, true)
    Os.setenv("BURRATA_NATIVE_LIB_DIR", applicationInfo.nativeLibraryDir, true)
    // Android has no writable /tmp or $HOME; std::env::temp_dir() would be /data/local/tmp.
    Os.setenv("TMPDIR", cacheDir.absolutePath, true)
    Os.setenv("HOME", filesDir.absolutePath, true)
    // Connector credentials: the daemon encrypts them under this Keystore-wrapped key.
    KeystoreVault.dataKeyHex(this)?.let { Os.setenv("BURRATA_CREDENTIAL_KEY", it, true) }
    extractPythonBundle()
    super.onCreate(savedInstanceState)
    if (android.os.Build.VERSION.SDK_INT >= 33 &&
      checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED
    ) requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), 1)
    window.decorView.setBackgroundColor(bg)
    // targetSdk 36 forces edge-to-edge and the WebView does not reliably report
    // env(safe-area-inset-*): inset the content view by the system bars, cutout and keyboard.
    val root = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
      val b = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime()
      )
      v.setPadding(b.left, b.top, b.right, b.bottom)
      WindowInsetsCompat.CONSUMED
    }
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
