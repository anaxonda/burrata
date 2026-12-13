package org.burrata.discovery

import android.content.Context
import android.content.Intent
import java.util.concurrent.ConcurrentHashMap

/**
 * The bridge Rust polls for provider sign-in (Spotify, YouTube Music). `start` opens
 * [ProviderLoginActivity]; `poll` returns "" while the user is still signing in, else a JSON result
 * `{"cookieHeader":..., "pageContext":...}` or `{"error":"cancelled"|...}`. Results are removed once read.
 * Strings in, strings out, so Rust needs no native callbacks.
 */
object ProviderLogin {
  private val results = ConcurrentHashMap<String, String>()
  private val open = ConcurrentHashMap<String, Boolean>()

  @JvmStatic
  fun start(context: Context, requestId: String, config: String): String {
    results.remove(requestId)
    open[requestId] = true
    val intent = Intent(context, ProviderLoginActivity::class.java)
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
      .putExtra("requestId", requestId)
      .putExtra("config", config)
    context.startActivity(intent)
    return "started"
  }

  @JvmStatic
  fun poll(context: Context, requestId: String): String = results.remove(requestId) ?: ""

  @JvmStatic
  fun cancel(context: Context, requestId: String): String {
    finish(requestId, """{"error":"cancelled"}""")
    ProviderLoginActivity.closeIfRequest(requestId)
    return "ok"
  }

  fun finish(requestId: String, json: String) {
    if (open.remove(requestId) != null) results[requestId] = json
  }
}
