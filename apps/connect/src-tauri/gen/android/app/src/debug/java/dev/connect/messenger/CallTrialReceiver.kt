package dev.connect.messenger

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.view.View
import android.widget.TextView
import org.json.JSONObject

/** The other half is `calls/trial.rs`. */
internal object CallTrial {
  @JvmStatic external fun begin(video: Boolean, incoming: Boolean, h264: Boolean)
  @JvmStatic external fun click(way: Int)
  @JvmStatic external fun report(): String
}

/**
 * Lets a test start a call and press the buttons of the call screen. Only in
 * development builds, and only `adb shell` may send this, see the manifest and
 * `e2e/phone-call.mjs`.
 */
class CallTrialReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    resultCode = Activity.RESULT_OK
    resultData = try {
      act(context, intent)
    } catch (error: Throwable) {
      resultCode = Activity.RESULT_CANCELED
      error.toString()
    }
  }

  private fun act(context: Context, intent: Intent): String {
    when (val action = intent.getStringExtra("do")) {
      "begin" -> {
        Timings.isMicrophoneRaw = intent.getBooleanExtra("raw", false)
        Timings.take()
        CallTrial.begin(
          intent.getBooleanExtra("video", true),
          intent.getBooleanExtra("incoming", false),
          intent.getBooleanExtra("h264", false),
        )
      }
      "click" -> CallTrial.click(intent.getIntExtra("way", 0))
      "press" -> {
        val name = "call_" + intent.getStringExtra("button")
        val id = context.resources.getIdentifier(name, "id", context.packageName)
        val button = CallActivity.shown?.findViewById<View>(id)
        check(button != null && button.isShown && button.isEnabled) { "no button $name" }
        button.performClick()
      }
      "report" -> return report()
      else -> error("unknown: $action")
    }
    return "ok"
  }

  private fun report(): String {
    val texts = listOf(R.id.call_name, R.id.call_time, R.id.call_path, R.id.call_details).mapNotNull { id ->
      CallActivity.shown?.findViewById<TextView>(id)?.takeIf { it.isShown }?.text?.toString()
    }
    return JSONObject(CallTrial.report())
      .put("screen", CallService.engine?.state?.toString() ?: "closed")
      .put("texts", texts.joinToString(" | "))
      .put("timings", JSONObject(Timings.take() as Map<*, *>))
      .toString()
  }
}
