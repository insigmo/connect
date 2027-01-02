package dev.connect.messenger

import android.Manifest.permission.POST_NOTIFICATIONS
import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationCompat.MessagingStyle
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.Person
import androidx.core.content.ContextCompat

/** What the user hears about while the app is not on the screen. */
internal object Notices {
  private const val MESSAGES = "messages"
  private const val CALLS = "incoming-calls"
  private const val STATE = "state"
  /** Every conversation has a notice of its own, by its tag. */
  private const val TALK = 2
  private const val RINGING = 3
  private const val ASLEEP = 4

  fun may(context: Context) =
    Build.VERSION.SDK_INT < 33 ||
      ContextCompat.checkSelfPermission(context, POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

  /** Whether the user would really see one. */
  fun areAllowed(context: Context) = may(context) && NotificationManagerCompat.from(context).areNotificationsEnabled()

  fun show(context: Context, notice: Notice) {
    val title = notice.title ?: context.getString(
      when {
        !notice.isRequest -> R.string.notice_new_message
        notice.isGroup -> R.string.notice_new_invitation
        else -> R.string.notice_new_request
      }
    )
    val builder = builder(context, MESSAGES, R.drawable.notice_message)
      .setContentTitle(title)
      .setContentIntent(open(context, notice.talk))
      .setAutoCancel(true)
      .setCategory(NotificationCompat.CATEGORY_MESSAGE)
      .setPriority(NotificationCompat.PRIORITY_HIGH)
      .setSilent(notice.isQuiet)
      // Until the phone is unlocked nobody learns who wrote.
      .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
      .setPublicVersion(
        builder(context, MESSAGES, R.drawable.notice_message)
          .setContentTitle(context.getString(if (notice.isRequest) R.string.notice_new_request else R.string.notice_new_message))
          .build()
      )
    val text = textOf(context, notice)
    if (notice.title == null || notice.isRequest) {
      if (notice.isRequest && notice.title != null) builder.setContentText(text)
      else if (notice.unread > 1) builder.setContentText(count(context, notice.unread))
    } else {
      builder.setStyle(conversation(context, notice, title, text))
    }
    post(context, notice.talk, TALK, builder.build())
  }

  private fun textOf(context: Context, notice: Notice): String = when {
    notice.isRequest -> context.getString(if (notice.isGroup) R.string.notice_invites else R.string.notice_asks)
    notice.isMissedCall -> context.getString(R.string.call_missed)
    !notice.text.isNullOrBlank() -> notice.text
    notice.file != null && VOICE.matches(notice.file) -> context.getString(R.string.notice_voice)
    notice.file != null -> context.getString(R.string.notice_file, notice.file)
    else -> count(context, notice.unread)
  }

  private fun count(context: Context, unread: Int) =
    context.resources.getQuantityString(R.plurals.notice_unread, unread, unread)

  /** The messages that are on the screen already stay above the new one. */
  private fun conversation(context: Context, notice: Notice, title: String, text: String): MessagingStyle {
    val manager = context.getSystemService(NotificationManager::class.java)
    val shown = manager.activeNotifications.find { it.id == TALK && it.tag == notice.talk }?.notification
    val earlier = shown?.let(MessagingStyle::extractMessagingStyleFromNotification)
    val style = earlier ?: MessagingStyle(Person.Builder().setName(context.getString(R.string.notice_me)).build())
    if (notice.isGroup) style.setConversationTitle(title).setGroupConversation(true)
    val name = if (notice.isGroup) notice.author ?: context.getString(R.string.notice_somebody) else title
    return style.addMessage(text, System.currentTimeMillis(), Person.Builder().setName(name).setKey(name).build())
  }

  fun clear(context: Context, talk: String) = NotificationManagerCompat.from(context).cancel(talk, TALK)

  /** Rings until the user answers or the caller gives up. */
  fun ring(context: Context, call: CallEngine) {
    val screen = activity(context, 1, CallActivity.intent(context))
    val answer = activity(context, 2, CallActivity.intent(context).setAction(CallActivity.ANSWER))
    val decline = PendingIntent.getService(
      context, 3, Intent(context, CallService::class.java).setAction(CallService.HANG_UP), PendingIntent.FLAG_IMMUTABLE
    )
    val person = Person.Builder().setName(call.name.ifBlank { context.getString(R.string.notice_somebody) }).setImportant(true).build()
    val notification = builder(context, CALLS, R.drawable.call_phone)
      .setContentText(context.getString(if (call.isVideoCall) R.string.call_incoming_video else R.string.call_incoming))
      .setContentIntent(screen)
      // Android opens the call screen by itself while the phone is locked.
      .setFullScreenIntent(screen, true)
      .setCategory(NotificationCompat.CATEGORY_CALL)
      .setPriority(NotificationCompat.PRIORITY_MAX)
      .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
      .setOngoing(true)
      .setStyle(NotificationCompat.CallStyle.forIncomingCall(person, decline, answer))
      .build()
    notification.flags = notification.flags or Notification.FLAG_INSISTENT
    post(context, null, RINGING, notification)
  }

  fun stopRinging(context: Context) = NotificationManagerCompat.from(context).cancel(RINGING)

  /** Nothing can arrive before the user has opened the app again. */
  fun sayAsleep(context: Context) {
    val notification = builder(context, STATE, R.drawable.notice_message)
      .setContentTitle(context.getString(R.string.notice_asleep))
      .setContentText(context.getString(R.string.notice_asleep_text))
      .setContentIntent(activity(context, 4, Intent(context, MainActivity::class.java)))
      .setAutoCancel(true)
      .build()
    post(context, null, ASLEEP, notification)
  }

  fun awake(context: Context) = NotificationManagerCompat.from(context).cancel(ASLEEP)

  /** The one that Android demands while the app keeps its connections. */
  fun connected(context: Context): Notification = builder(context, ConnectionService.CHANNEL, R.drawable.notice_message)
    .setContentTitle(context.getString(R.string.notice_connected))
    .setContentText(context.getString(R.string.notice_connected_text))
    .setContentIntent(activity(context, 5, Intent(context, MainActivity::class.java)))
    .setPriority(NotificationCompat.PRIORITY_MIN)
    .setOngoing(true)
    .setSilent(true)
    .setShowWhen(false)
    .build()

  private fun builder(context: Context, channel: String, icon: Int): NotificationCompat.Builder {
    createChannels(context)
    return NotificationCompat.Builder(context, channel)
      .setSmallIcon(icon)
      .setColor(ContextCompat.getColor(context, R.color.notice))
  }

  private fun createChannels(context: Context) {
    val manager = context.getSystemService(NotificationManager::class.java)
    val channel = { id: String, name: Int, importance: Int -> NotificationChannel(id, context.getString(name), importance) }
    val ringing = channel(CALLS, R.string.notice_channel_calls, NotificationManager.IMPORTANCE_HIGH).apply {
      val use = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
        .build()
      setSound(RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE), use)
      enableVibration(true)
      vibrationPattern = longArrayOf(0, 1000, 1000)
    }
    manager.createNotificationChannels(
      listOf(
        channel(MESSAGES, R.string.notice_channel_messages, NotificationManager.IMPORTANCE_HIGH),
        ringing,
        channel(STATE, R.string.notice_channel_state, NotificationManager.IMPORTANCE_DEFAULT),
        channel(ConnectionService.CHANNEL, R.string.notice_channel_connection, NotificationManager.IMPORTANCE_MIN),
      )
    )
  }

  /** The Rust side reads the address, see `talk_of` in `lib.rs`. A request has no page of its own. */
  private fun open(context: Context, talk: String): PendingIntent {
    val intent = Intent(context, MainActivity::class.java)
    val address = when {
      talk.startsWith("request:") -> null
      talk.startsWith("group:") -> "connect://group/${talk.removePrefix("group:")}"
      else -> "connect://talk/$talk"
    }
    if (address != null) intent.setAction(Intent.ACTION_VIEW).data = Uri.parse(address)
    return activity(context, 0, intent)
  }

  private fun activity(context: Context, number: Int, intent: Intent) = PendingIntent.getActivity(
    context, number, intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
  )

  @SuppressLint("MissingPermission")
  private fun post(context: Context, tag: String?, id: Int, notification: Notification) {
    if (areAllowed(context)) NotificationManagerCompat.from(context).notify(tag, id, notification)
  }
}
