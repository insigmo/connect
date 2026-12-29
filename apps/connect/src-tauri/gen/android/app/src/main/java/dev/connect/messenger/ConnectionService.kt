package dev.connect.messenger

import android.app.AlarmManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.core.content.edit

/**
 * Keeps the app running with its connections while it is not on the screen, so that
 * messages and calls arrive without any server that could wake the phone.
 *
 * The Rust side starts with the first activity of a process and not without one. If
 * Android has ended the process or was started again, the app can only ask the user
 * to open it.
 */
class ConnectionService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (!isAppRunning) {
      Notices.sayAsleep(this)
      stopSelf()
      return START_NOT_STICKY
    }
    val kind = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING else 0
    try {
      ServiceCompat.startForeground(this, NOTIFICATION, Notices.connected(this), kind)
      LookAround.plan(this)
    } catch (error: Exception) {
      Log.w(TAG, "no service for the connections", error)
    }
    // After the end of the process Android starts it again, to say that it sleeps.
    return START_STICKY
  }

  companion object {
    internal const val CHANNEL = "connection"
    private const val NOTIFICATION = 5
    private const val TAG = "ConnectService"
    private const val KEPT = "connection"
    private const val ON = "on"

    /** Whether the Rust side runs in this process. */
    @Volatile internal var isAppRunning = false

    /** Looks for messages at once. Set by the plugin. */
    @Volatile internal var lookAround: (() -> Unit)? = null

    /** Also known while the app does not run. */
    internal fun isWanted(context: Context) = kept(context).getBoolean(ON, false)

    private fun kept(context: Context) = context.getSharedPreferences(KEPT, Context.MODE_PRIVATE)

    internal fun set(context: Context, on: Boolean) {
      kept(context).edit { putBoolean(ON, on) }
      val service = Intent(context, ConnectionService::class.java)
      if (!on) {
        LookAround.cancel(context)
        context.stopService(service)
        return
      }
      Notices.awake(context)
      try {
        ContextCompat.startForegroundService(context, service)
      } catch (error: IllegalStateException) {
        // The app is not in front. It tries again when it is.
        Log.w(TAG, "no service in the background", error)
      }
    }
  }
}

/**
 * A phone that lies still sleeps, and connections may end meanwhile. So it wakes up
 * from time to time and reaches out to everyone.
 */
class LookAround : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val look = ConnectionService.lookAround ?: return
    // Released by the time, because nobody can say when everything has arrived.
    context.getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "connect:look-around")
      .acquire(LOOK_MS)
    look()
    plan(context)
  }

  companion object {
    /** Android allows no less while the phone sleeps deeply. */
    private const val PAUSE_MS = 10 * 60 * 1000L
    private const val LOOK_MS = 15 * 1000L

    internal fun plan(context: Context) {
      val at = SystemClock.elapsedRealtime() + PAUSE_MS
      context.getSystemService(AlarmManager::class.java)
        .setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, at, alarm(context))
    }

    internal fun cancel(context: Context) = context.getSystemService(AlarmManager::class.java).cancel(alarm(context))

    private fun alarm(context: Context) =
      PendingIntent.getBroadcast(context, 0, Intent(context, LookAround::class.java), PendingIntent.FLAG_IMMUTABLE)
  }
}

/** The phone was switched on, or the app was replaced by a newer one. */
class StartReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val isKnown = intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED
    if (isKnown && ConnectionService.isWanted(context)) Notices.sayAsleep(context)
  }
}
