package org.burrata.discovery

import android.annotation.SuppressLint
import android.app.Activity
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import org.json.JSONArray
import org.json.JSONObject

/**
 * The provider sign-in window: a plain WebView limited to the provider's sign-in hosts. The user
 * signs in and taps Done; the cookies of the allow-listed origins are read from the WebView's cookie jar
 * (HttpOnly ones included) and handed to Rust through [ProviderLogin]. The jar is cleared before the
 * window opens and again after the capture, so nothing of the provider stays in the WebView.
 */
class ProviderLoginActivity : Activity() {
  private var requestId = ""
  private var web: WebView? = null
  private var hosts = setOf<String>()
  private var cookieOrigins = listOf<String>()
  private var pageContextScript: String? = null
  private var finished = false

  companion object {
    @Volatile private var current: ProviderLoginActivity? = null
    // The app's own page on this device; cookies do not depend on the port.
    private const val APP_ORIGIN = "http://127.0.0.1/"

    /**
     * Empties the cookie jar except for the app's own local session. Every WebView of the app shares
     * the jar: without this the main page was signed out of its own server whenever the window opened or closed.
     */
    private fun clearProviderCookies() {
      val jar = CookieManager.getInstance()
      val own = jar.getCookie(APP_ORIGIN).orEmpty().split(";").map { it.trim() }.filter { it.contains("=") }
      jar.removeAllCookies(null)
      own.forEach { jar.setCookie(APP_ORIGIN, "$it; Path=/; HttpOnly; SameSite=Strict") }
      jar.flush()
    }

    fun closeIfRequest(id: String) { current?.takeIf { it.requestId == id }?.let { it.runOnUiThread { it.finishAndClear() } } }
  }

  @SuppressLint("SetJavaScriptEnabled")
  override fun onCreate(state: Bundle?) {
    super.onCreate(state)
    requestId = intent.getStringExtra("requestId") ?: ""
    val config = try { JSONObject(intent.getStringExtra("config") ?: "{}") } catch (e: Exception) { JSONObject() }
    hosts = config.optJSONArray("hosts").strings().toSet()
    cookieOrigins = config.optJSONArray("cookieOrigins").strings()
    pageContextScript = config.optString("pageContextScript").ifEmpty { null }
    val startUrl = config.optString("startUrl")
    if (requestId.isEmpty() || !allowed(startUrl)) {
      ProviderLogin.finish(requestId, """{"error":"blocked"}""")
      finish(); return
    }
    current = this
    clearProviderCookies()
    CookieManager.getInstance().setAcceptCookie(true)

    val view = WebView(this)
    web = view
    view.settings.apply {
      javaScriptEnabled = true
      domStorageEnabled = true
      allowFileAccess = false
      allowContentAccess = false
      mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
      // Google refuses sign-in in embedded views that announce themselves with "; wv".
      userAgentString = userAgentString.replace("; wv", "")
    }
    CookieManager.getInstance().setAcceptThirdPartyCookies(view, true)
    view.webChromeClient = WebChromeClient()
    view.webViewClient = object : WebViewClient() {
      override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest): Boolean = !allowed(r.url.toString())
      // Unhandled, a renderer exit kills the whole app. Close this window; the sign-in counts as cancelled.
      override fun onRenderProcessGone(v: WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean {
        web = null
        (v.parent as? ViewGroup)?.removeView(v)
        v.destroy()
        finishWith("""{"error":"cancelled"}""")
        return true
      }
    }

    val done = Button(this).apply { text = "Done signing in"; setOnClickListener { capture() } }
    val cancel = Button(this).apply { text = "Cancel"; setOnClickListener { finishWith("""{"error":"cancelled"}""") } }
    val bar = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      gravity = Gravity.CENTER
      setBackgroundColor(Color.parseColor("#111111"))
      addView(cancel, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
      addView(done, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
    }
    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      addView(view, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
      addView(bar, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
    }
    setContentView(root)
    view.loadUrl(startUrl)
  }

  private fun allowed(url: String): Boolean {
    if (url == "about:blank") return true
    val u = try { java.net.URI(url) } catch (e: Exception) { return false }
    return u.scheme == "https" && u.userInfo == null && u.port == -1 && (u.host ?: "") in hosts
  }

  /** Cookies of every origin, merged by name (a later origin does not replace an earlier one). */
  private fun cookieHeader(): String {
    val seen = LinkedHashMap<String, String>()
    for (origin in cookieOrigins) {
      val raw = CookieManager.getInstance().getCookie(origin) ?: continue
      for (part in raw.split(";")) {
        val pair = part.trim()
        val eq = pair.indexOf('=')
        if (eq > 0) seen.putIfAbsent(pair.substring(0, eq), pair)
      }
    }
    return seen.values.joinToString("; ")
  }

  private fun capture() {
    val header = cookieHeader()
    val script = pageContextScript
    val view = web
    if (script != null && view != null && view.url?.startsWith("https://music.youtube.com") == true) {
      view.evaluateJavascript(script) { value -> finishWith(result(header, decode(value))) }
    } else {
      finishWith(result(header, null))
    }
  }

  /** evaluateJavascript returns a JSON-encoded value: a quoted string, or `null`. */
  private fun decode(value: String?): String? {
    if (value == null || value == "null") return null
    return try { JSONArray("[$value]").getString(0) } catch (e: Exception) { null }
  }

  private fun result(header: String, context: String?): String =
    JSONObject().put("cookieHeader", header).apply { if (context != null) put("pageContext", context) }.toString()

  private fun finishWith(json: String) {
    ProviderLogin.finish(requestId, json)
    finishAndClear()
  }

  private fun finishAndClear() {
    if (finished) return
    finished = true
    clearProviderCookies()
    web?.apply { stopLoading(); loadUrl("about:blank"); destroy() }
    web = null
    finish()
  }

  override fun onDestroy() {
    if (current === this) current = null
    // A closed window (Back, system) is a cancel, never a silent success.
    ProviderLogin.finish(requestId, """{"error":"cancelled"}""")
    if (!finished) { finished = true; clearProviderCookies(); web?.destroy() }
    super.onDestroy()
  }

  private fun JSONArray?.strings(): List<String> = if (this == null) emptyList() else (0 until length()).map { getString(it) }
}
