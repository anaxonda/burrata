package org.burrata.discovery

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Binder
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.view.Gravity
import android.widget.TextView

/** The daemon calls from a worker once the prepared journal is durable. */
object AppRestart {
  private var foreground: MainActivity? = null
  private var pending = false
  private val lifetime = Binder()

  @JvmStatic
  fun restart(context: Context): String {
    Handler(Looper.getMainLooper()).post {
      pending = true
      runCatching { context.stopService(Intent(context, PlaybackService::class.java)) }
      foreground?.let { resume(it) }
    }
    return "ok"
  }

  fun resume(activity: MainActivity): Boolean {
    foreground = activity
    if (!pending) return false
    // Even a silently blocked start leaves a readable page. Leaving it
    // closes the frozen process so a manual launch opens the new profile.
    showFinished(activity)
    runCatching {
      activity.startActivity(Intent(activity, RestoreActivity::class.java)
        .putExtras(Bundle().apply { putBinder("oldProcess", lifetime) }))
    }
    return true
  }

  fun pause(activity: MainActivity) {
    if (foreground === activity) foreground = null
  }

  fun stopped(activity: MainActivity) {
    if (pending && foreground == null && !activity.isChangingConfigurations) {
      Process.killProcess(Process.myPid())
    }
  }

  fun showFinished(activity: Activity) {
    activity.setContentView(TextView(activity).apply {
      gravity = Gravity.CENTER
      textSize = 20f
      text = "Restore finished. Open Burrata again."
    })
  }
}

/** Runs in its own process. Never relaunch into the old singleTask activity. */
class RestoreActivity : Activity() {
  private val ui = Handler(Looper.getMainLooper())
  private val restart = RestoreRelaunch {
    startActivity(Intent(this, MainActivity::class.java)
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
  }

  override fun onCreate(state: Bundle?) {
    super.onCreate(state)
    AppRestart.showFinished(this)
    val old = intent.extras?.getBinder("oldProcess")
    if (old == null) {
      restart.closed()
    } else {
      try {
        old.linkToDeath({ ui.post { restart.closed() } }, 0)
      } catch (_: android.os.RemoteException) {
        restart.closed()
      }
    }
  }

  override fun onResume() {
    super.onResume()
    restart.visible(true)
  }

  override fun onPause() {
    restart.visible(false)
    super.onPause()
  }
}
