package dev.connect.messenger

import android.Manifest.permission.RECORD_AUDIO
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner

/**
 * Keeps the app running during a call, also in the background. Android demands a
 * notification for it.
 */
class CallService : Service() {
  private var screenOff: PowerManager.WakeLock? = null
  private var lastStart = 0

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    lastStart = startId
    val call = engine
    if (intent?.action == HANG_UP) call?.hangUp()
    // Android demands this after every start, even if the call is over already.
    showNotification(call)
    if (engine == null) stopSelf(startId)
    return START_NOT_STICKY
  }

  override fun onCreate() {
    super.onCreate()
    running = this
  }

  override fun onDestroy() {
    running = null
    darken(false)
    super.onDestroy()
  }

  /** At the ear the screen is off, so that the cheek presses nothing. */
  private fun darken(on: Boolean) {
    if (on == (screenOff?.isHeld == true)) return
    if (!on) {
      screenOff?.release()
      return
    }
    val lock = screenOff ?: getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK, "connect:call")
      .also { screenOff = it }
    // Longer than any call; the end of the service releases it.
    lock.acquire(12 * 60 * 60 * 1000L)
  }

  private fun showNotification(call: CallEngine?) {
    val notifications = getSystemService(NotificationManager::class.java)
    val name = getString(R.string.call_channel)
    // It is there to be found, not to disturb.
    notifications.createNotificationChannel(NotificationChannel(CHANNEL, name, NotificationManager.IMPORTANCE_LOW))
    val open = PendingIntent.getActivity(this, 0, CallActivity.intent(this), PendingIntent.FLAG_IMMUTABLE)
    val hangUp = PendingIntent.getService(
      this, 1, Intent(this, CallService::class.java).setAction(HANG_UP), PendingIntent.FLAG_IMMUTABLE
    )
    val person = Person.Builder().setName(call?.name?.ifBlank { null } ?: getString(R.string.app_name)).build()
    val notification = NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.call_phone)
      .setContentIntent(open)
      .setCategory(NotificationCompat.CATEGORY_CALL)
      .setOngoing(true)
      .setStyle(NotificationCompat.CallStyle.forOngoingCall(person, hangUp))
      .build()
    try {
      ServiceCompat.startForeground(this, NOTIFICATION, notification, kinds(call))
    } catch (error: Exception) {
      // The call goes on while the app is in front.
      Log.w("ConnectCall", "no service for the call", error)
    }
  }

  private fun kinds(call: CallEngine?): Int {
    if (Build.VERSION.SDK_INT < 30) return 0
    // Android refuses the second kind without the permission.
    val microphone = if (call?.may(RECORD_AUDIO) == true) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0
    return ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL or microphone
  }

  companion object {
    private const val CHANNEL = "calls"
    private const val NOTIFICATION = 1
    internal const val HANG_UP = "dev.connect.messenger.HANG_UP"

    private var running: CallService? = null

    /** The call that goes on, for the thread that draws. */
    internal var engine: CallEngine? = null
      private set

    /** Shows a call that the Rust side has begun, or shows it again. */
    internal fun open(context: Context, id: Long, name: String, isVideoCall: Boolean) {
      if (engine?.id != id) {
        val call = CallEngine(context.applicationContext, id, name, isVideoCall)
        // The one before has ended, but its end may not have been noticed yet.
        engine?.ended = null
        engine = call
        val isInFront = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
        // Android opens no screen for an app in the background, but shows a notice.
        call.moved = { stage ->
          if (stage == Stage.INCOMING && !isInFront) Notices.ring(call.appContext, call) else Notices.stopRinging(call.appContext)
        }
        call.ended = {
          if (engine === call) engine = null
          // Only the last start: Android ends the app if one is never answered. That
          // one finds no call and stops by itself.
          running?.let { it.stopSelf(it.lastStart) }
        }
        call.start()
        refresh(context)
      }
      context.startActivity(CallActivity.intent(context).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    /** Brings back the screen of a call that goes on. */
    internal fun showAgain(context: Context) {
      if (engine?.state?.stage?.isOver == false) context.startActivity(CallActivity.intent(context))
    }

    /** Again after a permission was given or the screen came back. */
    internal fun refresh(context: Context) {
      if (engine == null) return
      try {
        ContextCompat.startForegroundService(context, Intent(context, CallService::class.java))
      } catch (error: IllegalStateException) {
        // The app is not in front. The call screen tries again.
        Log.w("ConnectCall", "no service in the background", error)
      }
    }

    internal fun setAtEar(on: Boolean) {
      running?.darken(on)
    }
  }
}
