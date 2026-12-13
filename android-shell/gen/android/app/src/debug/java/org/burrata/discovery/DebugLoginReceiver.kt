package org.burrata.discovery

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import org.json.JSONObject
import kotlin.concurrent.thread

/**
 * Debug builds only: opens the provider sign-in window (`--es provider spotify|youtube`) and logs how it ended
 * (never the cookie values), so the window can be checked on a device without the Rust side.
 */
class DebugLoginReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val provider = intent.getStringExtra("provider") ?: "spotify"
    val cfg = if (provider == "youtube") JSONObject()
      .put("startUrl", "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com")
      .put("hosts", org.json.JSONArray(listOf("accounts.google.com", "music.youtube.com")))
      .put("cookieOrigins", org.json.JSONArray(listOf("https://accounts.google.com", "https://www.youtube.com", "https://music.youtube.com")))
    else JSONObject()
      .put("startUrl", "https://accounts.spotify.com/en/login")
      .put("hosts", org.json.JSONArray(listOf("accounts.spotify.com", "open.spotify.com")))
      .put("cookieOrigins", org.json.JSONArray(listOf("https://accounts.spotify.com", "https://open.spotify.com", "https://www.spotify.com")))
    val id = "debug-$provider"
    ProviderLogin.start(context, id, cfg.toString())
    val app = context.applicationContext
    thread {
      repeat(600) {
        val r = ProviderLogin.poll(app, id)
        if (r.isNotEmpty()) {
          val o = JSONObject(r)
          Log.i("burrata-login", "result error=${o.optString("error")} cookieNames=${o.optString("cookieHeader").split(";").map { it.trim().substringBefore('=') }.filter { it.isNotEmpty() }}")
          return@thread
        }
        Thread.sleep(500)
      }
    }
  }
}
