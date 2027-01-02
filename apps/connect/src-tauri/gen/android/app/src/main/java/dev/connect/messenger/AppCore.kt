package dev.connect.messenger

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject

/**
 * What the Rust side needs from Android while there may be no activity. The other half
 * is `errands.rs`.
 */
internal object AppCore {
  private val main = Handler(Looper.getMainLooper())

  /** A page for an activity that came after the first one of this process. */
  @JvmStatic external fun openWindow()

  /** Waits for the next errand. */
  @JvmStatic private external fun nextErrand(): String

  /** Once in a process, after its Rust side was loaded. */
  fun start(context: Context) {
    val app = context.applicationContext
    val work = {
      while (true) {
        val errand = nextErrand()
        if (errand.isNotEmpty()) main.post { run(app, JSONObject(errand)) }
      }
    }
    Thread(work, "errands").apply { isDaemon = true }.start()
  }

  private fun run(context: Context, errand: JSONObject) {
    try {
      when (errand.getString("do")) {
        "notice" -> Notices.show(context, Notice(errand.getJSONObject("notice")))
        "noticeGone" -> Notices.clear(context, errand.getString("talk"))
        "background" -> {
          val on = errand.getBoolean("on")
          ConnectionService.set(context, on)
          if (on && !Notices.may(context)) MainActivity.current?.askForNotices()
        }
        "call" -> CallService.open(context, errand.getLong("id"), errand.getString("name"), errand.getBoolean("video"))
      }
    } catch (error: Exception) {
      // Only the kind of failure: a message may contain a name or a text.
      Log.w("ConnectCore", "an errand failed: ${error.javaClass.simpleName}")
    }
  }
}

/** `NoticeDto` in `notice.rs`. */
internal class Notice(from: JSONObject) {
  val talk: String = from.getString("talk")
  val isRequest = from.getBoolean("request")
  val isGroup = from.getBoolean("group")
  /** Nothing if the notice must not say from whom. */
  val title = from.textOrNull("title")
  val author = from.textOrNull("author")
  val text = from.textOrNull("text")
  val file = from.textOrNull("file")
  val isMissedCall = from.getBoolean("missedCall")
  /** Everything new asks to make no sound. */
  val isQuiet = from.getBoolean("quiet")
  val unread = from.getInt("unread")

  private fun JSONObject.textOrNull(name: String) = if (isNull(name)) null else getString(name)
}
