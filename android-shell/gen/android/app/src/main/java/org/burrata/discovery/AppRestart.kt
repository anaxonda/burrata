package org.burrata.discovery

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.Context

/**
 * Restarts the app after a restored backup was staged: the next start applies it. The embedded daemon asks for this over JNI
 * (`android-shell/src/lib.rs`), once the restore worker has finished. A relaunch is scheduled first; when the system refuses to
 * start the activity from the background the app simply stays closed and the next launch applies the restore.
 */
object AppRestart {
  @JvmStatic
  fun restart(context: Context): String {
    try {
      val launch = context.packageManager.getLaunchIntentForPackage(context.packageName)
      if (launch != null) {
        launch.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK or android.content.Intent.FLAG_ACTIVITY_CLEAR_TASK)
        val pending = PendingIntent.getActivity(context, 7438, launch, PendingIntent.FLAG_CANCEL_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        (context.getSystemService(Context.ALARM_SERVICE) as AlarmManager)
          .set(AlarmManager.RTC, System.currentTimeMillis() + 800, pending)
      }
    } catch (_: Exception) {}
    // Stop the playback service with the process: nothing of the old profile may keep running.
    try { context.stopService(android.content.Intent(context, PlaybackService::class.java)) } catch (_: Exception) {}
    android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({ android.os.Process.killProcess(android.os.Process.myPid()) }, 300)
    return "ok"
  }
}
