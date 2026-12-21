package org.burrata.discovery

import android.os.Bundle
import android.system.Os
import android.view.View
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.File
import java.util.zip.ZipInputStream

class MainActivity : TauriActivity() {
  companion object {
    /** True while an activity exists; the playback service ends the process only when none does. */
    @Volatile var alive = false
    /** True once an activity of this process has started the native event loop. */
    @Volatile var started = false
    private const val MIC_REQUEST = 2
  }

  /**
   * The process outlives the activity (playback goes on after a swipe from recents), but the native event loop
   * of the first activity is parked, so a later activity cannot open a Tauri window. It shows the same UI from
   * the still-running daemon in its own WebView; the browser session cookie from the first pairing is kept.
   */
  private fun showReattachedUi() {
    val addr = try { File(filesDir, "daemon-addr").readText().trim() } catch (_: Exception) { "" }
    if (addr.isEmpty()) return
    val origin = "http://$addr"
    val view = android.webkit.WebView(this)
    view.setBackgroundColor(0xFF101412.toInt())
    view.settings.javaScriptEnabled = true
    view.settings.domStorageEnabled = true
    view.settings.mediaPlaybackRequiresUserGesture = true
    if (androidx.webkit.WebViewFeature.isFeatureSupported(androidx.webkit.WebViewFeature.DOCUMENT_START_SCRIPT)) {
      androidx.webkit.WebViewCompat.addDocumentStartJavaScript(view, "window.__BURRATA_NATIVE_OUTPUT__ = true;", setOf(origin))
    }
    view.webViewClient = object : android.webkit.WebViewClient() {
      override fun shouldOverrideUrlLoading(v: android.webkit.WebView, request: android.webkit.WebResourceRequest): Boolean {
        val target = request.url
        if ("${target.scheme}://${target.authority}" == origin) return false
        try { startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, target)) } catch (_: Exception) {}
        return true
      }
    }
    this.webView = view
    applyInsets()
    installBridge(view)
    installPartyFullscreen(view)
    setContentView(view)
    view.loadUrl("$origin/")
  }

  override fun onDestroy() {
    restorePartyBars()
    alive = false
    super.onDestroy()
  }

  private var webView: android.webkit.WebView? = null
  private var pendingShare: String? = null
  private val ui = android.os.Handler(android.os.Looper.getMainLooper())

  // Folder picker: the system tree chooser (Storage Access Framework). No broad storage permission is needed:
  // the app keeps the persisted grant for exactly the folder the user picked.
  private val treeLauncher = registerForActivityResult(
    androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult()
  ) { result ->
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { pickingLibrary = false; deliverFolder(""); return@registerForActivityResult }
    val read = android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION
    val write = android.content.Intent.FLAG_GRANT_WRITE_URI_PERMISSION
    try {
      // A download folder needs write access. A library folder asks for write too, so deleting a track's file
      // can work; a provider that refuses it still grants plain read access.
      if (pickingLibrary) {
        try { contentResolver.takePersistableUriPermission(uri, read or write) }
        catch (e: Exception) { contentResolver.takePersistableUriPermission(uri, read) }
      } else contentResolver.takePersistableUriPermission(uri, read or write)
    } catch (e: Exception) { pickingLibrary = false; deliverFolder(""); return@registerForActivityResult }
    val label = StorageExport.folderLabel(uri)
    if (pickingLibrary) {
      pickingLibrary = false
      SafLibrary.addRoot(this, uri.toString(), label)
    } else StorageExport.saveExportFolder(this, uri.toString(), label)
    deliverFolder(label)
  }
  private var pickingLibrary = false

  // Backup files. Restore: the system document picker, then the chosen file is copied into app storage (the daemon
  // reads plain paths, never content URIs) and its path goes to the page. Save: the newest backup in the app's private
  // backup folder is copied to a document the person creates, so it survives an uninstall.
  private val backupPickLauncher = registerForActivityResult(
    androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult()
  ) { result ->
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { deliverBackup("__burrataBackupPicked", org.json.JSONObject()); return@registerForActivityResult }
    Thread {
      val out = org.json.JSONObject()
      try {
        val dir = File(filesDir, "backup-import")
        dir.mkdirs()
        // One imported file at a time: a restore never needs the older copies.
        dir.listFiles()?.forEach { it.delete() }
        val target = File(dir, "import-${System.currentTimeMillis()}.burrata-backup")
        val input = contentResolver.openInputStream(uri) ?: throw java.io.IOException("The file could not be opened")
        input.use { source -> target.outputStream().use { sink -> source.copyTo(sink) } }
        out.put("path", target.absolutePath)
      } catch (e: Exception) {
        out.put("error", "Could not read that file: ${e.message ?: "unknown error"}")
      }
      ui.post { deliverBackup("__burrataBackupPicked", out) }
    }.start()
  }

  /** Backup archives in the daemon's private backup folder (`<files>/data/backups`), newest first. */
  private fun privateBackups(): List<File> =
    filesDir.walkTopDown().maxDepth(5)
      .filter { it.isFile && it.name.endsWith(".burrata-backup") && it.parentFile?.name == "backups" }
      .sortedByDescending { it.lastModified() }
      .toList()

  private var backupToSave: File? = null
  private val backupSaveLauncher = registerForActivityResult(
    androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult()
  ) { result ->
    val uri = result.data?.data
    val source = backupToSave
    backupToSave = null
    if (result.resultCode != RESULT_OK || uri == null || source == null) { deliverBackup("__burrataBackupSaved", org.json.JSONObject()); return@registerForActivityResult }
    Thread {
      val out = org.json.JSONObject()
      try {
        val sink = contentResolver.openOutputStream(uri, "w") ?: throw java.io.IOException("The destination could not be opened")
        sink.use { destination -> source.inputStream().use { it.copyTo(destination) } }
        var label = "the chosen file"
        contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
          if (it.moveToFirst()) label = it.getString(0) ?: label
        }
        out.put("label", label)
      } catch (e: Exception) {
        out.put("error", e.message ?: "The backup could not be saved")
      }
      ui.post { deliverBackup("__burrataBackupSaved", out) }
    }.start()
  }

  private fun deliverBackup(callback: String, result: org.json.JSONObject) {
    val quoted = org.json.JSONObject.quote(result.toString())
    webView?.evaluateJavascript("(function(){if(typeof window.$callback==='function')window.$callback($quoted);})()", null)
  }

  private fun deliverFolder(id: String) {
    val quoted = org.json.JSONObject.quote(id)
    webView?.evaluateJavascript("(function(){if(typeof window.__burrataFolderPicked==='function')window.__burrataFolderPicked($quoted);})()", null)
  }

  private fun deliverQr(text: String, error: String) {
    val result = org.json.JSONObject().put("text", text).put("error", error)
    webView?.evaluateJavascript("(function(){if(typeof window.__burrataQrScanned==='function')window.__burrataQrScanned($result);})()", null)
  }

  // SSL error handling permits paired self-signed servers. Bridge access independently
  // requires the loaded main document's pin, even when Android trusts the chain.
  private var remoteVerified = false

  private fun fingerprint(cert: android.net.http.SslCertificate?): String? = try {
    cert?.x509Certificate?.let {
      java.security.MessageDigest.getInstance("SHA-256").digest(it.encoded).joinToString("") { b -> "%02X".format(b) }
    }
  } catch (_: Exception) { null }

  private var localUrl: String? = null
  private var remoteOrigin: String? = null
  private var remoteFingerprint: String? = null

  private fun normalizeFingerprint(text: String?): String? {
    val hex = text?.removePrefix("SHA256:")?.replace(":", "")?.uppercase() ?: return null
    return if (hex.length == 64 && hex.all { it in '0'..'9' || it in 'A'..'F' }) hex else null
  }

  /** Track main-document navigation while preserving the shell client. */
  private inner class PinningClient(private val inner: android.webkit.WebViewClient) : android.webkit.WebViewClient() {
    override fun shouldInterceptRequest(view: android.webkit.WebView, request: android.webkit.WebResourceRequest) = inner.shouldInterceptRequest(view, request)
    override fun shouldOverrideUrlLoading(view: android.webkit.WebView, request: android.webkit.WebResourceRequest): Boolean {
      val target = request.url
      val origin = remoteOrigin
      // Inside the remote server's own pages the navigation stays; the local rules cover the rest.
      if (origin != null && "${target.scheme}://${target.authority}" == origin) return false
      return inner.shouldOverrideUrlLoading(view, request)
    }
    override fun onPageStarted(view: android.webkit.WebView, url: String, favicon: android.graphics.Bitmap?) {
      if (view === bridgeView) remoteVerified = false
      inner.onPageStarted(view, url, favicon)
    }
    override fun onPageFinished(view: android.webkit.WebView, url: String) {
      if (view === bridgeView && remoteOrigin != null && url == view.url) {
        val uri = android.net.Uri.parse(url)
        remoteVerified = "${uri.scheme}://${uri.authority}" == remoteOrigin &&
          matchesPin(remoteFingerprint, fingerprint(view.certificate))
      }
      inner.onPageFinished(view, url)
    }
    override fun doUpdateVisitedHistory(view: android.webkit.WebView, url: String, isReload: Boolean) = inner.doUpdateVisitedHistory(view, url, isReload)
    override fun onReceivedError(view: android.webkit.WebView, request: android.webkit.WebResourceRequest, error: android.webkit.WebResourceError) = inner.onReceivedError(view, request, error)
    override fun onReceivedSslError(view: android.webkit.WebView, handler: android.webkit.SslErrorHandler, error: android.net.http.SslError) {
      val pinned = remoteFingerprint
      val origin = remoteOrigin
      val uri = android.net.Uri.parse(error.url)
      val sameOrigin = origin != null && "${uri.scheme}://${uri.authority}" == origin
      if (sameOrigin && matchesPin(pinned, fingerprint(error.certificate))) handler.proceed() else handler.cancel()
    }
  }

  private fun installPinning(view: android.webkit.WebView) {
    if (view.webViewClient is PinningClient) return
    view.webViewClient = PinningClient(view.webViewClient)
  }

  /** Back from a remote server's first screen returns to this phone. */
  /**
   * Back. With targetSdk 36 the system's predictive Back finishes the activity unless a dispatcher callback
   * handles it, and finishing ends the app's event loop while playback is still running. The page keeps one
   * history entry per open sheet and page step; with none left we are at a tab root, where Back sends Burrata
   * to the background like any music app (playback and the foreground service continue).
   */
  private fun handleBack() {
    val view = webView
    if (remoteOrigin != null && view != null && !view.canGoBack()) { leaveRemote(); return }
    if (view != null && remoteOrigin == null) {
      // The page decides (close the top sheet, step back one page): its history entries can be skipped by the
      // WebView, so canGoBack() is not a reliable answer.
      view.evaluateJavascript("(typeof window.__burrataBack==='function'&&window.__burrataBack())===true") { handled ->
        if (handled != "true") ui.post { if (view.canGoBack()) view.goBack() else moveTaskToBack(true) }
      }
      return
    }
    if (view != null && view.canGoBack()) { view.goBack(); return }
    moveTaskToBack(true)
  }

  private fun leaveRemote() {
    java.io.File(filesDir, "remote-origin").delete()
    remoteOrigin = null
    remoteFingerprint = null
    val view = webView ?: return
    installBridge(view)
    view.loadUrl(localUrl ?: return)
  }

  private var bridgeGeneration = 0
  private var bridgeView: android.webkit.WebView? = null

  private fun installBridge(view: android.webkit.WebView) {
    remoteVerified = false
    installPinning(view)
    val generation = ++bridgeGeneration
    if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
      if (generation == 1) android.util.Log.w("Burrata", "Web message listener unavailable; Android bridge disabled")
      return
    }
    bridgeView?.let { WebViewCompat.removeWebMessageListener(it, "BurrataAndroid") }
    bridgeView = null
    val addr = try { File(filesDir, "daemon-addr").readText().trim() } catch (_: Exception) { return }
    val rules = bridgeOrigins(addr, remoteOrigin, remoteFingerprint)
    if (rules.isEmpty()) return
    val bridge = FolderBridge()
    WebViewCompat.addWebMessageListener(view, "BurrataAndroid", rules) {
      _, message, source, isMainFrame, reply ->
      // Discard messages from the old document even after leaving remote mode.
      if (!isMainFrame || generation != bridgeGeneration || message.type != WebMessageCompat.TYPE_STRING) return@addWebMessageListener
      if (source.scheme == "https" && (!remoteVerified ||
          !matchesPin(remoteFingerprint, fingerprint(view.certificate)))) return@addWebMessageListener
      val request = try { org.json.JSONObject(message.data ?: return@addWebMessageListener) }
        catch (_: Exception) { return@addWebMessageListener }
      val id = request.opt("id") as? Number ?: return@addWebMessageListener
      val result = try {
        val args = request.getJSONArray("args")
        when (request.getString("method")) {
          "setBarsLight" -> bridge.setBarsLight(args.getBoolean(0))
          "keepScreenOn" -> bridge.keepScreenOn(args.getBoolean(0))
          "connectRemote" -> bridge.connectRemote(args.getString(0))
          "scanQr" -> bridge.scanQr()
          "remoteInfo" -> bridge.remoteInfo()
          "forgetRemote" -> bridge.forgetRemote()
          "outputRoute" -> bridge.outputRoute()
          "micAllowed" -> bridge.micAllowed()
          "requestMic" -> bridge.requestMic()
          "batteryExempt" -> bridge.batteryExempt()
          "requestBatteryExemption" -> bridge.requestBatteryExemption()
          "exportFolder" -> bridge.exportFolder()
          "clearExportFolder" -> bridge.clearExportFolder()
          "pickLibraryFolder" -> bridge.pickLibraryFolder()
          "pickBackupFile" -> bridge.pickBackupFile()
          "saveBackupFile" -> bridge.saveBackupFile(args.getString(0))
          "pickFolder" -> bridge.pickFolder()
          else -> null
        }
      } catch (_: Exception) { null }
      val response = org.json.JSONObject().put("id", id)
      if (result != null) response.put("result", if (result is Unit) true else result)
      reply.postMessage(response.toString())
    }
    bridgeView = view
  }

  private inner class FolderBridge {
    /** The page's theme: dark icons on the (transparent) bars for the light theme, light icons otherwise. */
    fun setBarsLight(light: Boolean) {
      runOnUiThread {
        val c = WindowCompat.getInsetsController(window, window.decorView)
        c.isAppearanceLightStatusBars = light
        c.isAppearanceLightNavigationBars = light
        window.decorView.setBackgroundColor(if (light) 0xFFF4F4F1.toInt() else 0xFF101412.toInt())
      }
    }
    /** The party screen keeps the display on while it is shown (FLAG_KEEP_SCREEN_ON), and releases it on leave. */
    fun keepScreenOn(on: Boolean) {
      runOnUiThread {
        if (on) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      }
    }

    /** Link from the other Burrata's Pair action. Returns "" when the connection was started. */
    fun connectRemote(link: String): String {
      // The bridge stays attached while a remote server's page is shown: that page gets nothing.
      if (remoteOrigin != null) return "Leave the other server first"
      val uri = try { android.net.Uri.parse(link.trim()) } catch (e: Exception) { return "Not a link" }
      val address: String?
      val code: String?
      var fp: String? = null
      if (uri.scheme == "burrata" && uri.host == "pair") {
        address = uri.getQueryParameters("address").firstOrNull { it.startsWith("https://") }
        code = uri.getQueryParameter("code")
        fp = uri.getQueryParameter("fp")
      } else if (uri.scheme == "https") {
        address = "https://${uri.authority}"
        code = Regex("(?:^|&)pair=([A-Za-z0-9-]+)").find(uri.fragment ?: "")?.groupValues?.get(1)
        fp = uri.getQueryParameter("fp")
      } else return "Use the pairing link of the other Burrata"
      if (address == null || code == null || code.length > 64) return "The link has no address or code"
      val origin = android.net.Uri.parse(address).let { "${it.scheme}://${it.authority}" }
      if (!validRemoteOrigin(origin)) return "Invalid server address"
      val pin = normalizeFingerprint(fp)
      ui.post {
        val view = webView ?: return@post
        if (localUrl == null) localUrl = view.url?.substringBefore('#')
        restorePartyBars()
        remoteOrigin = origin
        remoteFingerprint = pin
        installBridge(view)
        // The Rust navigation guard reads this file: only this one https origin may be shown.
        java.io.File(filesDir, "remote-origin").writeText(origin)
        view.loadUrl("$origin/#pair=$code")
      }
      return ""
    }
    /** The camera scanner; the text of the QR code goes to window.__burrataQrScanned (empty text: cancelled). */
    fun scanQr() {
      if (remoteOrigin != null) return
      ui.post {
        try {
          val options = com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(com.google.mlkit.vision.barcode.common.Barcode.FORMAT_QR_CODE)
            .build()
          com.google.mlkit.vision.codescanner.GmsBarcodeScanning.getClient(this@MainActivity, options).startScan()
            .addOnSuccessListener { barcode -> deliverQr(barcode.rawValue ?: "", "") }
            .addOnCanceledListener { deliverQr("", "") }
            .addOnFailureListener { deliverQr("", "The camera scanner is not available here. Type the number instead.") }
        } catch (e: Exception) { deliverQr("", "The camera scanner is not available here. Type the number instead.") }
      }
    }

    fun remoteInfo(): String = remoteOrigin ?: ""
    fun forgetRemote() { if (remoteOrigin != null) ui.post { leaveRemote() } }

    /** The current audio output and the delay the system reports for it ("" when unknown or on a remote page). */
    fun outputRoute(): String {
      if (remoteOrigin != null) return ""
      return try { OutputRoute.describe(this@MainActivity) } catch (_: Exception) { "" }
    }

    /** Microphone access, needed only while "Measure exactly" listens to the speaker. */
    fun micAllowed(): Boolean =
      checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED

    /** Asks on the first "Measure exactly"; the answer arrives at `window.__burrataMicResult(granted)`. */
    fun requestMic() {
      if (remoteOrigin != null) return
      ui.post { requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO), MIC_REQUEST) }
    }

    /** Battery optimisation exemption: asked for only when the user turns on something long-running. */
    fun batteryExempt(): Boolean =
      (getSystemService(POWER_SERVICE) as android.os.PowerManager).isIgnoringBatteryOptimizations(packageName)

    fun requestBatteryExemption() {
      if (remoteOrigin != null || batteryExempt()) return
      ui.post {
        try {
          startActivity(
            android.content.Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
              .setData(android.net.Uri.parse("package:$packageName"))
          )
        } catch (_: Exception) {}
      }
    }

    /** Readable name of the chosen download folder ("Download/Burrata"), or "" when none is set. */
    fun exportFolder(): String = StorageExport.exportFolderLabel(this@MainActivity)

    fun clearExportFolder() {
      if (remoteOrigin != null) return
      StorageExport.clearExportFolder(this@MainActivity)
    }

    /** Grant a music folder for the library (read-only persisted grant); the page gets its readable name. */
    fun pickLibraryFolder() {
      if (remoteOrigin != null) return
      ui.post {
        pickingLibrary = true
        try {
          treeLauncher.launch(android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT_TREE))
        } catch (e: Exception) { pickingLibrary = false; deliverFolder("") }
      }
    }

    /** Choose a `.burrata-backup` file to restore: the page gets the app-storage path of a copy (window.__burrataBackupPicked). */
    fun pickBackupFile() {
      if (remoteOrigin != null) return
      ui.post {
        try {
          val intent = android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(android.content.Intent.CATEGORY_OPENABLE)
            .setType("*/*")
          backupPickLauncher.launch(intent)
        } catch (e: Exception) { deliverBackup("__burrataBackupPicked", org.json.JSONObject().put("error", "No file picker is available")) }
      }
    }

    /** Save a copy of a backup (the newest when `fileName` is empty) to a document the person creates (window.__burrataBackupSaved). */
    fun saveBackupFile(fileName: String) {
      if (remoteOrigin != null) return
      ui.post {
        val source = privateBackups().firstOrNull { fileName.isEmpty() || it.name == fileName }
        if (source == null) {
          deliverBackup("__burrataBackupSaved", org.json.JSONObject().put("error", "There is no backup to save yet. Create one first."))
          return@post
        }
        backupToSave = source
        try {
          val intent = android.content.Intent(android.content.Intent.ACTION_CREATE_DOCUMENT)
            .addCategory(android.content.Intent.CATEGORY_OPENABLE)
            .setType("application/octet-stream")
            .putExtra(android.content.Intent.EXTRA_TITLE, source.name)
          backupSaveLauncher.launch(intent)
        } catch (e: Exception) {
          backupToSave = null
          deliverBackup("__burrataBackupSaved", org.json.JSONObject().put("error", "No file picker is available"))
        }
      }
    }

    fun pickFolder() {
      if (remoteOrigin != null) return
      ui.post {
        try {
          treeLauncher.launch(android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT_TREE))
        } catch (e: Exception) { deliverFolder("") }
      }
    }
  }

  private data class PartyBars(val behavior: Int, val visibility: Map<Int, Boolean>)
  private var partyBars: PartyBars? = null

  private fun enterPartyFullscreen(): Boolean {
    if (partyBars != null) return true
    val insets = ViewCompat.getRootWindowInsets(window.decorView) ?: return false
    val controller = WindowCompat.getInsetsController(window, window.decorView)
    val types = listOf(WindowInsetsCompat.Type.statusBars(), WindowInsetsCompat.Type.navigationBars(),
      WindowInsetsCompat.Type.captionBar())
    partyBars = PartyBars(controller.systemBarsBehavior, types.associateWith(insets::isVisible))
    controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    controller.hide(WindowInsetsCompat.Type.systemBars())
    return true
  }

  private fun restorePartyBars() {
    val original = partyBars ?: return
    partyBars = null
    val controller = WindowCompat.getInsetsController(window, window.decorView)
    controller.systemBarsBehavior = original.behavior
    original.visibility.forEach { (type, wasVisible) ->
      if (wasVisible) controller.show(type) else controller.hide(type)
    }
  }

  private fun installPartyFullscreen(view: android.webkit.WebView) {
    if (!androidx.webkit.WebViewFeature.isFeatureSupported(androidx.webkit.WebViewFeature.WEB_MESSAGE_LISTENER)) return
    val addr = try { File(filesDir, "daemon-addr").readText().trim() } catch (_: Exception) { return }
    val port = addr.substringAfterLast(':').toIntOrNull() ?: return
    if (addr != "127.0.0.1:$port" || port !in 1..65535) return
    val origin = "http://$addr"
    androidx.webkit.WebViewCompat.addWebMessageListener(view, "BurrataPartyFullscreen", setOf(origin)) {
      _, message, sourceOrigin, isMainFrame, reply ->
      if (isMainFrame && remoteOrigin == null && "${sourceOrigin.scheme}://${sourceOrigin.authority}" == origin) {
        when (message.data) {
          "enter" -> reply.postMessage(if (enterPartyFullscreen()) "entered" else "unavailable")
          "exit" -> {
            restorePartyBars()
            reply.postMessage("exited")
          }
        }
      }
    }
  }

  override fun onWebViewCreate(webView: android.webkit.WebView) {
    super.onWebViewCreate(webView)
    this.webView = webView
    applyInsets()
    installBridge(webView)
    installPartyFullscreen(webView)
  }

  override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    if (requestCode != MIC_REQUEST) return
    val granted = grantResults.isNotEmpty() && grantResults[0] == android.content.pm.PackageManager.PERMISSION_GRANTED
    webView?.evaluateJavascript("(function(){if(typeof window.__burrataMicResult==='function')window.__burrataMicResult($granted);})()", null)
  }

  override fun onNewIntent(intent: android.content.Intent) {
    super.onNewIntent(intent)
    handleShare(intent)
  }

  /** Shared text (cold or warm start) becomes a preview-only search; bounded and JSON-escaped. */
  private fun handleShare(intent: android.content.Intent?) {
    if (intent?.action != android.content.Intent.ACTION_SEND || intent.type != "text/plain") return
    val text = intent.getStringExtra(android.content.Intent.EXTRA_TEXT)?.take(4000) ?: return
    pendingShare = text
    deliverShare(0)
  }

  /** The page may not be ready yet (cold start): retry until it accepts, for up to ~30 s. */
  private fun deliverShare(attempt: Int) {
    val text = pendingShare ?: return
    if (attempt > 60) { pendingShare = null; return }
    val view = webView
    if (view == null) { ui.postDelayed({ deliverShare(attempt + 1) }, 500); return }
    val quoted = org.json.JSONObject.quote(text)
    view.evaluateJavascript("(function(){return typeof window.__burrataShare==='function'&&window.__burrataShare($quoted);})()") { result ->
      if (result == "true") pendingShare = null else ui.postDelayed({ deliverShare(attempt + 1) }, 500)
    }
  }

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
    alive = true
    val bg = 0xFF101412.toInt() // Burrata background, shown behind the system bars
    enableEdgeToEdge(SystemBarStyle.dark(android.graphics.Color.TRANSPARENT), SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
    // The Rust side reads these (A1b diagnostics, later the engine data dirs).
    Os.setenv("BURRATA_FILES_DIR", filesDir.absolutePath, true)
    Os.setenv("BURRATA_SECRETS_DIR", noBackupFilesDir.absolutePath, true)
    Os.setenv("BURRATA_NATIVE_LIB_DIR", applicationInfo.nativeLibraryDir, true)
    // Android has no writable /tmp or $HOME; std::env::temp_dir() would be /data/local/tmp.
    Os.setenv("TMPDIR", cacheDir.absolutePath, true)
    Os.setenv("HOME", filesDir.absolutePath, true)
    // Connector credentials: the daemon encrypts them under this Keystore-wrapped key.
    KeystoreVault.dataKeyHex(this)?.let { Os.setenv("BURRATA_CREDENTIAL_KEY", it, true) }
    java.io.File(filesDir, "remote-origin").delete() // a remote session never survives a restart
    val reattach = started
    started = true
    extractPythonBundle()
    super.onCreate(savedInstanceState)
    if (reattach) showReattachedUi()
    // Added after the framework's own callbacks so it runs first.
    onBackPressedDispatcher.addCallback(this, object : androidx.activity.OnBackPressedCallback(true) {
      override fun handleOnBackPressed() = handleBack()
    })
    if (android.os.Build.VERSION.SDK_INT >= 33 &&
      checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED
    ) requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), 1)
    handleShare(intent)
    window.decorView.setBackgroundColor(bg)
    // Edge-to-edge: the content view is NOT padded for the bars or cutout, so page backgrounds reach every
    // edge. The real insets go to the page as --android-inset-* CSS variables; only the keyboard still
    // shrinks the content view so it never covers an input.
    window.isNavigationBarContrastEnforced = false
    val root = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      val ime = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      v.setPadding(0, 0, 0, ime)
      // With the keyboard up it already covers the bottom bar area.
      pushInsets(bars.top, bars.right, if (ime > 0) 0 else bars.bottom, bars.left)
      WindowInsetsCompat.CONSUMED
    }
  }

  private var insetScriptHandler: androidx.webkit.ScriptHandler? = null
  private var lastInsetJs: String? = null

  /** Sets the CSS variables now and registers the same script to run at the start of every later page load. */
  private fun pushInsets(top: Int, right: Int, bottom: Int, left: Int) {
    val js = InsetScript.build(top, right, bottom, left, resources.displayMetrics.density)
    if (js == lastInsetJs) return
    lastInsetJs = js
    applyInsets()
  }

  private fun applyInsets() {
    val js = lastInsetJs ?: return
    val view = webView ?: return
    view.evaluateJavascript(js, null)
    if (androidx.webkit.WebViewFeature.isFeatureSupported(androidx.webkit.WebViewFeature.DOCUMENT_START_SCRIPT)) {
      insetScriptHandler?.remove()
      insetScriptHandler = androidx.webkit.WebViewCompat.addDocumentStartJavaScript(view, js, setOf("*"))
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
