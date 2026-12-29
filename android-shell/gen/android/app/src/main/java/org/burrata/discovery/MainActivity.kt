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

class MainActivity : TauriActivity() {
  companion object {
    /** True while an activity exists; the playback service ends the process only when none does. */
    @Volatile var alive = false
    /** True once an activity of this process has started the native event loop. */
    @Volatile var started = false
    private var pythonPreparing = false
    private const val NOTIFICATION_REQUEST = 1
    /** Outlives activity re-creation, so repeated renderer exits are counted. */
    private val pageRestarts = RestartBudget(limit = 3, windowMs = 60_000)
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
    requests.invalidate()
    bridgeGeneration++
    bridgeView = null
    alive = false
    super.onDestroy()
  }

  private var webView: android.webkit.WebView? = null
  private var pendingShare: String? = null
  private val ui = android.os.Handler(android.os.Looper.getMainLooper())

  private val requests = BridgeRequests()

  // Never let the registry replay a pre-recreation result to a new document.
  private fun <I, O> launch(
    request: BridgeRequests.Ticket,
    contract: androidx.activity.result.contract.ActivityResultContract<I, O>,
    input: I,
    consume: (O) -> Unit
  ) {
    val launcher = activityResultRegistry.register(java.util.UUID.randomUUID().toString(), contract) { result ->
      if (request.current) {
        try { consume(result) } catch (_: Exception) { request.finish(failure("unavailable")) }
      }
    }
    // Let the registry finish dispatch before it drops this one-shot key.
    request.unregister = { ui.post { launcher.unregister() } }
    launcher.launch(input)
  }

  // Folder picker: the system tree chooser (Storage Access Framework). No broad storage permission is needed:
  // the app keeps the persisted grant for exactly the folder the user picked.
  private fun folderResult(request: BridgeRequests.Ticket, pickingLibrary: Boolean, result: androidx.activity.result.ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { request.finish(""); return }
    val read = android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION
    val write = android.content.Intent.FLAG_GRANT_WRITE_URI_PERMISSION
    try {
      // A download folder needs write access. A library folder asks for write too, so deleting a track's file
      // can work; a provider that refuses it still grants plain read access.
      if (pickingLibrary) {
        try { contentResolver.takePersistableUriPermission(uri, read or write) }
        catch (e: Exception) { contentResolver.takePersistableUriPermission(uri, read) }
      } else contentResolver.takePersistableUriPermission(uri, read or write)
    } catch (e: Exception) { request.finish(""); return }
    val label = StorageExport.folderLabel(uri)
    if (pickingLibrary) {
      SafLibrary.addRoot(this, uri.toString(), label)
    } else StorageExport.saveExportFolder(this, uri.toString(), label)
    request.finish(label)
  }

  // Backup files. Restore: the system document picker, then the chosen file is copied into app storage (the daemon
  // reads plain paths, never content URIs) and its path goes to the page. Save: the newest backup in the app's private
  // backup folder is copied to a document the person creates, so it survives an uninstall.
  private fun importResult(request: BridgeRequests.Ticket, result: androidx.activity.result.ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { request.finish(org.json.JSONObject()); return }
    Thread {
      val out = org.json.JSONObject()
      var staged: File? = null
      try {
        val target = request.stageImport(cacheDir)
        staged = target
        request.checkActive()
        val input = contentResolver.openInputStream(uri) ?: throw java.io.IOException("The file could not be opened")
        input.use { source -> target.outputStream().use { sink -> request.copyBackup(source, sink) } }
        out.put("path", target.absolutePath)
      } catch (e: Exception) {
        staged?.let(::discardImport)
        staged = null
        out.put("error", "Could not read that file: ${e.message ?: "unknown error"}")
      }
      ui.post {
        // Navigation may have won the race after the final write.
        if (request.current) request.finish(out) else staged?.let(::discardImport)
      }
    }.start()
  }

  /** Backup archives in the daemon's private backup folder (`<files>/data/backups`), newest first. */
  private fun privateBackups(): List<File> =
    filesDir.walkTopDown().maxDepth(5)
      .filter { it.isFile && it.name.endsWith(".burrata-backup") && it.parentFile?.name == "backups" }
      .sortedByDescending { it.lastModified() }
      .toList()

  private fun saveResult(request: BridgeRequests.Ticket, source: File, result: androidx.activity.result.ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { request.finish(org.json.JSONObject()); return }
    Thread {
      val out = org.json.JSONObject()
      try {
        request.checkActive()
        val sink = contentResolver.openOutputStream(uri, "w") ?: throw java.io.IOException("The destination could not be opened")
        sink.use { destination -> source.inputStream().use { request.copyBackup(it, destination) } }
        request.checkActive()
        var label = "the chosen file"
        contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
          if (it.moveToFirst()) label = it.getString(0) ?: label
        }
        out.put("label", label)
      } catch (e: Exception) {
        out.put("error", e.message ?: "The backup could not be saved")
      }
      ui.post { request.finish(out) }
    }.start()
  }

  // The text goes to the document the person created; a document left incomplete is deleted.
  private fun textResult(request: BridgeRequests.Ticket, name: String, bytes: ByteArray, result: androidx.activity.result.ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != RESULT_OK || uri == null) { request.finish(org.json.JSONObject()); return }
    Thread {
      val out = org.json.JSONObject()
      var opened = false
      try {
        request.checkActive()
        val sink = contentResolver.openOutputStream(uri, "wt") ?: throw java.io.IOException("The destination could not be opened")
        opened = true
        sink.use { request.copyBackup(bytes.inputStream(), it) }
        out.put("label", documentColumn(uri, android.provider.OpenableColumns.DISPLAY_NAME) ?: name)
      } catch (_: Exception) {
        // A document that was never opened for writing is untouched and may be the person's own, even an empty one.
        if (opened) {
          try { android.provider.DocumentsContract.deleteDocument(contentResolver, uri) } catch (_: Exception) {}
        }
        out.put("error", "The file could not be saved")
      }
      ui.post { request.finish(out) }
    }.start()
  }

  private fun documentColumn(uri: android.net.Uri, column: String): String? = try {
    contentResolver.query(uri, arrayOf(column), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
  } catch (_: Exception) { null }

  private fun failure(reason: String) = org.json.JSONObject().put("error", reason)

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
    override fun onRenderProcessGone(view: android.webkit.WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean =
      recoverFromPageExit(view, detail.didCrash())
    override fun shouldInterceptRequest(view: android.webkit.WebView, request: android.webkit.WebResourceRequest) = inner.shouldInterceptRequest(view, request)
    override fun shouldOverrideUrlLoading(view: android.webkit.WebView, request: android.webkit.WebResourceRequest): Boolean {
      val target = request.url
      val origin = remoteOrigin
      if (request.isForMainFrame && request.hasGesture() && target.scheme == "https" &&
          target.authority == "github.com" && target.path?.startsWith("/anaxonda/burrata/releases/tag/") == true) {
        try { startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, target)) } catch (_: Exception) {}
        return true
      }
      // Inside the remote server's own pages the navigation stays; the local rules cover the rest.
      if (origin != null && "${target.scheme}://${target.authority}" == origin) return false
      return inner.shouldOverrideUrlLoading(view, request)
    }
    override fun onPageStarted(view: android.webkit.WebView, url: String, favicon: android.graphics.Bitmap?) {
      if (view === bridgeView) {
        requests.invalidate()
        remoteVerified = false
      }
      inner.onPageStarted(view, url, favicon)
    }
    override fun onPageFinished(view: android.webkit.WebView, url: String) {
      if (view === bridgeView && remoteOrigin != null && url == view.url) {
        val uri = android.net.Uri.parse(url)
        remoteVerified = "${uri.scheme}://${uri.authority}" == remoteOrigin &&
          matchesPin(remoteFingerprint, fingerprint(view.certificate))
        if (remoteVerified) view.evaluateJavascript("window.dispatchEvent(new Event('bridge-ready'))", null)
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

  /**
   * The page's renderer process ended (out of memory, or a WebView crash). Unhandled, Android kills the whole
   * app and the music with it. Drop the dead view and rebuild the window: the recreated activity shows the UI
   * of the still-running daemon, and playback goes on in the service. A renderer that keeps dying closes the
   * window instead of looping.
   */
  private fun recoverFromPageExit(view: android.webkit.WebView, crashed: Boolean): Boolean {
    android.util.Log.w("Burrata", "page process ended (crashed=$crashed)")
    if (view === bridgeView) { bridgeView = null; bridgeGeneration++; requests.invalidate() }
    val current = view === webView
    if (current) { webView = null; insetScriptHandler = null }
    (view.parent as? android.view.ViewGroup)?.removeView(view)
    view.destroy()
    if (!current || isFinishing || isDestroyed) return true
    if (pageRestarts.allow(android.os.SystemClock.elapsedRealtime())) recreate() else finish()
    return true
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

  // Posted navigation actions must also belong to the current document.
  private fun postNavigation(action: () -> Unit) {
    val document = requests.document
    ui.post { if (document === requests.document) action() }
  }

  private var bridgeGeneration = 0
  private var bridgeView: android.webkit.WebView? = null

  private fun installBridge(view: android.webkit.WebView) {
    remoteVerified = false
    requests.invalidate()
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
      val request = try { org.json.JSONObject(message.data ?: return@addWebMessageListener) }
        catch (_: Exception) { return@addWebMessageListener }
      val id = request.opt("id") as? Number ?: return@addWebMessageListener
      fun respond(value: Any) {
        if (generation == bridgeGeneration) {
          reply.postMessage(org.json.JSONObject().put("id", id).put("result", value).toString())
        }
      }
      if (source.scheme != "http" && (source.scheme != "https" || !remoteVerified ||
          !matchesPin(remoteFingerprint, fingerprint(view.certificate)))) {
        respond(failure("not-ready"))
        return@addWebMessageListener
      }
      val method = request.optString("method")
      val args = request.optJSONArray("args") ?: return@addWebMessageListener
      if (remoteOrigin != null && !remoteAllowed(method)) {
        respond(failure("refused"))
        return@addWebMessageListener
      }

      val kind = when (method) {
        "pickFolder", "pickLibraryFolder" -> "tree"
        "scanQr", "requestMic", "requestBatteryExemption", "pickBackupFile", "saveBackupFile", "saveTextFile" -> method
        else -> null
      }
      if (kind != null) {
        val ticket = requests.begin(kind, ::respond)
        if (ticket == null) {
          respond(failure("busy"))
          return@addWebMessageListener
        }
        try {
          when (method) {
            "scanQr" -> bridge.scanQr(ticket)
            "requestBatteryExemption" -> bridge.requestBatteryExemption(ticket)
            "requestMic" -> bridge.requestMic(ticket)
            "pickLibraryFolder" -> bridge.pickLibraryFolder(ticket)
            "pickBackupFile" -> bridge.pickBackupFile(ticket)
            "saveBackupFile" -> bridge.saveBackupFile(ticket, args.getString(0))
            "saveTextFile" -> bridge.saveTextFile(ticket, args.getString(0), args.getString(1))
            "pickFolder" -> bridge.pickFolder(ticket)
          }
        } catch (_: Exception) { ticket.finish(failure("unavailable")) }
        return@addWebMessageListener
      }
      val result = try {
        when (method) {
          "searchLyrics" -> bridge.searchLyrics(args.getString(0))
          "setBarsLight" -> { bridge.setBarsLight(args.getBoolean(0)); true }
          "keepScreenOn" -> { bridge.keepScreenOn(args.getBoolean(0)); true }
          "connectRemote" -> bridge.connectRemote(args.getString(0))
          "remoteInfo" -> bridge.remoteInfo()
          "forgetRemote" -> { bridge.forgetRemote(); true }
          "outputRoute" -> bridge.outputRoute()
          "micAllowed" -> bridge.micAllowed()
          "batteryExempt" -> bridge.batteryExempt()
          "exportFolder" -> bridge.exportFolder()
          "clearExportFolder" -> { bridge.clearExportFolder(); true }
          else -> failure("unavailable")
        }
      } catch (_: Exception) { failure("unavailable") }
      respond(result)
    }
    bridgeView = view
  }

  private inner class FolderBridge {
    fun searchLyrics(query: String): Boolean {
      if (query.length > 2048 || !query.endsWith(" lyrics")) return false
      val uri = android.net.Uri.parse("https://www.google.com/search").buildUpon()
        .appendQueryParameter("q", query).build()
      startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, uri))
      return true
    }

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
      postNavigation {
        val view = webView ?: return@postNavigation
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
    fun scanQr(request: BridgeRequests.Ticket) {
      val options = com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions.Builder()
        .setBarcodeFormats(com.google.mlkit.vision.barcode.common.Barcode.FORMAT_QR_CODE)
        .build()
      com.google.mlkit.vision.codescanner.GmsBarcodeScanning.getClient(this@MainActivity, options).startScan()
        .addOnSuccessListener { request.finish(org.json.JSONObject().put("text", it.rawValue ?: "")) }
        .addOnCanceledListener { request.finish(org.json.JSONObject()) }
        .addOnFailureListener { request.finish(failure("The camera scanner is not available here. Type the number instead.")) }
    }

    fun remoteInfo(): String = remoteOrigin ?: ""
    fun forgetRemote() { if (remoteOrigin != null) postNavigation { leaveRemote() } }

    /** The current audio output and the delay the system reports for it ("" when unknown). */
    fun outputRoute(): String {
      return try { OutputRoute.describe(this@MainActivity) } catch (_: Exception) { "" }
    }

    /** Microphone access, needed only while "Measure exactly" listens to the speaker. */
    fun micAllowed(): Boolean =
      checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED

    fun requestMic(request: BridgeRequests.Ticket) {
      launch(request, androidx.activity.result.contract.ActivityResultContracts.RequestPermission(),
        android.Manifest.permission.RECORD_AUDIO) { request.finish(it) }
    }

    /** Battery optimisation exemption: asked for only when the user turns on something long-running. */
    fun batteryExempt(): Boolean =
      (getSystemService(POWER_SERVICE) as android.os.PowerManager).isIgnoringBatteryOptimizations(packageName)

    fun requestBatteryExemption(request: BridgeRequests.Ticket) {
      if (batteryExempt()) return request.finish(true)
      val intent = android.content.Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
        .setData(android.net.Uri.parse("package:$packageName"))
      launch(request, androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(), intent) {
        request.finish(batteryExempt())
      }
    }

    /** Readable name of the chosen download folder ("Download/Burrata"), or "" when none is set. */
    fun exportFolder(): String = StorageExport.exportFolderLabel(this@MainActivity)

    fun clearExportFolder() {
      StorageExport.clearExportFolder(this@MainActivity)
    }

    private fun pickTree(request: BridgeRequests.Ticket, library: Boolean) {
      launch(request, androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(),
        android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT_TREE)) { folderResult(request, library, it) }
    }

    fun pickLibraryFolder(request: BridgeRequests.Ticket) = pickTree(request, true)
    fun pickFolder(request: BridgeRequests.Ticket) = pickTree(request, false)

    fun pickBackupFile(request: BridgeRequests.Ticket) {
      val intent = android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT)
        .addCategory(android.content.Intent.CATEGORY_OPENABLE)
        .setType("*/*")
      launch(request, androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(), intent) {
        importResult(request, it)
      }
    }

    fun saveBackupFile(request: BridgeRequests.Ticket, fileName: String) {
      val source = privateBackups().firstOrNull { fileName.isEmpty() || it.name == fileName }
        ?: return request.finish(failure("There is no backup to save yet. Create one first."))
      val intent = android.content.Intent(android.content.Intent.ACTION_CREATE_DOCUMENT)
        .addCategory(android.content.Intent.CATEGORY_OPENABLE)
        .setType("application/octet-stream")
        .putExtra(android.content.Intent.EXTRA_TITLE, source.name)
      launch(request, androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(), intent) {
        saveResult(request, source, it)
      }
    }

    fun saveTextFile(request: BridgeRequests.Ticket, fileName: String, text: String) {
      // Every character is at least one byte, so the first test spares encoding an oversized text.
      val bytes = if (text.length > MAX_TEXT_FILE_BYTES) null else text.toByteArray(Charsets.UTF_8)
      if (bytes == null || bytes.size > MAX_TEXT_FILE_BYTES) return request.finish(failure("The file is too large to save"))
      val name = safeFileName(fileName)
      // The type the system itself gives this extension, so the save dialog does not append a second one.
      val type = android.webkit.MimeTypeMap.getSingleton()
        .getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"
      val intent = android.content.Intent(android.content.Intent.ACTION_CREATE_DOCUMENT)
        .addCategory(android.content.Intent.CATEGORY_OPENABLE)
        .setType(type)
        .putExtra(android.content.Intent.EXTRA_TITLE, name)
      try {
        launch(request, androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult(), intent) {
          textResult(request, name, bytes, it)
        }
      } catch (_: Exception) { request.finish(failure("The file could not be saved")) }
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
    // wry sets its own client after this callback, which would drop ours and with it onRenderProcessGone.
    ui.post { if (this.webView === webView) installPinning(webView) }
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
    if (remoteOrigin != null || isDestroyed) { pendingShare = null; return }
    val text = pendingShare ?: return
    if (attempt > 60) { pendingShare = null; return }
    val view = webView
    if (view == null) { ui.postDelayed({ deliverShare(attempt + 1) }, 500); return }
    val quoted = org.json.JSONObject.quote(text)
    view.evaluateJavascript("(function(){return typeof window.__burrataShare==='function'&&window.__burrataShare($quoted);})()") { result ->
      if (result == "true") pendingShare = null else ui.postDelayed({ deliverShare(attempt + 1) }, 500)
    }
  }

  private external fun syncNetwork(visible: Boolean, unmetered: Boolean)
  private var syncVisible = false
  private val connectivity by lazy { getSystemService(android.net.ConnectivityManager::class.java) }
  private val refreshSync = object : Runnable {
    override fun run() {
      if (!syncVisible) return
      val unmetered = runCatching {
        val manager = connectivity ?: return@runCatching false
        val caps = manager.getNetworkCapabilities(manager.activeNetwork) ?: return@runCatching false
        caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED) &&
          !caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) &&
          !manager.isActiveNetworkMetered
      }.getOrDefault(false)
      syncNetwork(true, unmetered)
      ui.removeCallbacks(this)
      ui.postDelayed(this, 10_000)
    }
  }
  private val syncCallback = object : android.net.ConnectivityManager.NetworkCallback() {
    override fun onLost(network: android.net.Network) = changed()
    override fun onAvailable(network: android.net.Network) = changed()
    override fun onCapabilitiesChanged(network: android.net.Network, caps: android.net.NetworkCapabilities) = changed()
    private fun changed() {
      syncNetwork(false, false)
      ui.post(refreshSync)
    }
  }

  override fun onStop() {
    super.onStop()
    AppRestart.stopped(this)
  }

  override fun onPause() {
    AppRestart.pause(this)
    syncVisible = false
    syncNetwork(false, false)
    ui.removeCallbacks(refreshSync)
    runCatching { connectivity?.unregisterNetworkCallback(syncCallback) }
    super.onPause()
  }

  override fun onResume() {
    super.onResume()
    if (AppRestart.resume(this)) return
    syncVisible = true
    runCatching { connectivity?.registerDefaultNetworkCallback(syncCallback) }
      .onSuccess { refreshSync.run() }
      .onFailure { syncNetwork(true, false) }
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
    // Returns at once. Before super.onCreate, which starts the Rust side.
    preparePython()
    super.onCreate(savedInstanceState)
    if (reattach) showReattachedUi()
    // Added after the framework's own callbacks so it runs first.
    onBackPressedDispatcher.addCallback(this, object : androidx.activity.OnBackPressedCallback(true) {
      override fun handleOnBackPressed() = handleBack()
    })
    // Native startup prompt only. No bridge request owns or receives this result.
    if (android.os.Build.VERSION.SDK_INT >= 33 &&
      checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED
    ) requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), NOTIFICATION_REQUEST)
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

  /**
   * Unpack assets/pybundle.zip (trimmed CPython stdlib + extension modules) once per bundle content, off the
   * main thread and once per process. What runs Python waits for the outcome in `py.status`.
   */
  private fun preparePython() {
    if (pythonPreparing) return
    pythonPreparing = true
    val app = applicationContext
    // Read by the Rust side: only an outcome written for this start counts.
    val start = java.util.UUID.randomUUID().toString()
    Os.setenv("BURRATA_PYTHON_START", start, true)
    PyBundle.installInBackground(
      app.filesDir,
      start,
      version = {
        // The package update time only where the APK cannot be read: it repeats the unpack after every update.
        PyBundle.version(File(app.applicationInfo.sourceDir), "assets/pybundle.zip")
          ?: app.packageManager.getPackageInfo(app.packageName, 0).lastUpdateTime.toString()
      },
      // A build without the bundle fails here too, and what needs Python says so.
      open = { app.assets.open("pybundle.zip") },
      onError = { e -> android.util.Log.w("burrata", "python helper not unpacked: ${e.javaClass.simpleName}") },
    )
  }
}
