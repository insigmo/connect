package dev.connect.messenger

import android.Manifest.permission.RECORD_AUDIO
import android.annotation.SuppressLint
import android.app.Activity
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.provider.Settings
import androidx.appcompat.app.AppCompatDelegate
import androidx.core.content.ContextCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.concurrent.Executors
import org.json.JSONArray

@InvokeArg
class SecretArgs {
  lateinit var name: String
  /** Hexadecimal. Nothing when loading. */
  var secret: String? = null
}

@InvokeArg
class CopyArgs {
  /** A file of the app. */
  lateinit var path: String
  /** What the user picked in the system's dialog. */
  lateinit var uri: String
}

@InvokeArg
class TextArgs {
  lateinit var text: String
}

@InvokeArg
class ThemeArgs {
  /** `light`, `dark`, or anything else for the theme of the phone. */
  lateinit var theme: String
  lateinit var look: String
  /** The heading of a conversation is on the screen. */
  var chat: Boolean = false
}

@InvokeArg
class VoiceArgs {
  /** The number of the recording. */
  var id: Long = 0
}

@InvokeArg
class WatchArgs {
  lateinit var channel: Channel
}

/**
 * What only Android's own interfaces can do. `phone.rs` is the other half and the
 * only caller: the web page has no permission for any of this.
 */
@TauriPlugin
class PhonePlugin(private val activity: Activity) : Plugin(activity) {
  private val vault = KeyVault(activity.applicationContext)
  /** Commands arrive on the thread that draws. */
  private val background = Executors.newCachedThreadPool()
  private val main = Handler(Looper.getMainLooper())
  private var networkWatch: ConnectivityManager.NetworkCallback? = null

  @Command
  fun loadSecret(invoke: Invoke) = later(invoke) {
    val args = invoke.parseArgs(SecretArgs::class.java)
    val answer = JSObject()
    vault.load(args.name)?.let { secret ->
      answer.put("secret", hex(secret))
      secret.fill(0)
    }
    answer
  }

  @Command
  fun saveSecret(invoke: Invoke) = later(invoke) {
    val args = invoke.parseArgs(SecretArgs::class.java)
    val secret = bytes(requireNotNull(args.secret))
    vault.save(args.name, secret)
    secret.fill(0)
    JSObject()
  }

  /** Copies what the user picked into a new file of the app. */
  @Command
  fun copyIn(invoke: Invoke) = later(invoke) {
    val args = invoke.parseArgs(CopyArgs::class.java)
    val uri = document(args.uri)
    val target = File(args.path)
    try {
      val source = resolver.openInputStream(uri) ?: throw IOException("nothing to read")
      val size = source.use { from -> FileOutputStream(target).use { to -> from.copyTo(to) } }
      JSObject().apply {
        put("name", nameOf(uri))
        put("size", size)
      }
    } catch (error: Exception) {
      target.delete()
      throw error
    }
  }

  /** Copies a file of the app to where the user wants it. */
  @Command
  fun copyOut(invoke: Invoke) = later(invoke) {
    val args = invoke.parseArgs(CopyArgs::class.java)
    val uri = document(args.uri)
    try {
      // "t": a document that is replaced may have been longer.
      val target = resolver.openOutputStream(uri, "wt") ?: throw IOException("nothing to write to")
      target.use { to -> File(args.path).inputStream().use { from -> from.copyTo(to) } }
    } catch (error: Exception) {
      // The system has created it already, and half a file helps nobody.
      runCatching { DocumentsContract.deleteDocument(resolver, uri) }
      throw error
    }
    JSObject()
  }

  @Command
  fun shareText(invoke: Invoke) {
    val args = invoke.parseArgs(TextArgs::class.java)
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, args.text)
    start(invoke, Intent.createChooser(send, activity.getString(R.string.share_invite)))
  }

  /** The Rust side has checked that this is a web address. */
  @Command
  fun openWebAddress(invoke: Invoke) {
    val args = invoke.parseArgs(TextArgs::class.java)
    val view = Intent(Intent.ACTION_VIEW, Uri.parse(args.text)).addCategory(Intent.CATEGORY_BROWSABLE)
    start(invoke, view)
  }

  @Command
  fun setTheme(invoke: Invoke) {
    val args = invoke.parseArgs(ThemeArgs::class.java)
    Look.keep(activity, args.look)
    current?.showHeading(args.chat)
    AppCompatDelegate.setDefaultNightMode(
      when (args.theme) {
        "light" -> AppCompatDelegate.MODE_NIGHT_NO
        "dark" -> AppCompatDelegate.MODE_NIGHT_YES
        else -> AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM
      }
    )
    invoke.resolve()
  }

  @Command
  fun noticeAccess(invoke: Invoke) {
    val power = activity.getSystemService(PowerManager::class.java)
    invoke.resolve(JSObject().apply {
      put("allowed", Notices.areAllowed(activity))
      put("awake", power.isIgnoringBatteryOptimizations(activity.packageName))
    })
  }

  /** `allowed` or `awake`: the page of the system where the user decides about it. */
  @Command
  @SuppressLint("BatteryLife")
  fun askNoticeAccess(invoke: Invoke) {
    val name = activity.packageName
    val page = if (invoke.parseArgs(TextArgs::class.java).text == "awake") {
      Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$name"))
    } else {
      Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, name)
    }
    start(invoke, page)
  }

  /** What the camera and the chips of this phone can do with video. */
  @Command
  fun videoAbilities(invoke: Invoke) = later(invoke) {
    val formats = DeviceCodecs.formats()
    val (lines, perSecond) = formats.firstOrNull()?.let { DeviceCodecs.best(it, CameraFeed.isFast(activity)) } ?: Pair(0, 0)
    JSObject().apply {
      put("codecs", JSONArray(formats.map { it.label }))
      put("lines", lines)
      put("perSecond", perSecond)
    }
  }

  /** `granted` since before, `allowed` only now, or `refused`. */
  @Command
  fun askForMicrophone(invoke: Invoke) {
    val answer = { access: String -> invoke.resolve(JSObject().apply { put("access", access) }) }
    val page = current
    when {
      ContextCompat.checkSelfPermission(activity, RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED -> answer("granted")
      page == null -> answer("refused")
      else -> page.askForMicrophone { isAllowed -> answer(if (isAllowed) "allowed" else "refused") }
    }
  }

  @Command
  fun recordVoice(invoke: Invoke) {
    VoiceSound.record(activity.applicationContext, invoke.parseArgs(VoiceArgs::class.java).id)
    invoke.resolve()
  }

  /** Tells the channel when the phone has another network or other addresses. */
  @Command
  fun watchNetwork(invoke: Invoke) {
    val channel = invoke.parseArgs(WatchArgs::class.java).channel
    val connectivity = activity.getSystemService(ConnectivityManager::class.java)
    networkWatch?.let { connectivity.unregisterNetworkCallback(it) }
    val tell = Runnable { channel.send(JSObject()) }
    ConnectionService.lookAround = { main.post(tell) }
    val watch = object : ConnectivityManager.NetworkCallback() {
      override fun onAvailable(network: Network) = soon()

      override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = soon()

      /** One change is reported in several steps. */
      private fun soon() {
        main.removeCallbacks(tell)
        main.postDelayed(tell, SETTLE_MS)
      }
    }
    connectivity.registerDefaultNetworkCallback(watch, main)
    networkWatch = watch
    invoke.resolve()
  }

  /** The activity on the screen. The first one, which Tauri gave to this plugin, may be gone. */
  private val current: MainActivity?
    get() = MainActivity.current

  private val resolver: ContentResolver
    get() = activity.contentResolver

  private fun later(invoke: Invoke, work: () -> JSObject) {
    background.execute {
      try {
        invoke.resolve(work())
      } catch (error: Exception) {
        // Only the kind of failure: a message may contain a name or a path.
        invoke.reject(error.javaClass.simpleName)
      }
    }
  }

  private fun start(invoke: Invoke, intent: Intent) {
    try {
      (current ?: activity).startActivity(intent)
      invoke.resolve()
    } catch (error: Exception) {
      invoke.reject(error.javaClass.simpleName)
    }
  }

  /**
   * Any app can answer the system's dialog. A `file:` address could name the
   * private files of this app, which would then be sent to somebody.
   */
  private fun document(address: String): Uri {
    val uri = Uri.parse(address)
    require(uri.scheme == ContentResolver.SCHEME_CONTENT) { "not a document" }
    return uri
  }

  private fun nameOf(uri: Uri): String {
    val columns = arrayOf(OpenableColumns.DISPLAY_NAME)
    val name = resolver.query(uri, columns, null, null, null)?.use { row ->
      if (row.moveToFirst() && !row.isNull(0)) row.getString(0) else null
    }
    return name ?: ""
  }

  private fun hex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }

  private fun bytes(hex: String): ByteArray =
    ByteArray(hex.length / 2) { hex.substring(2 * it, 2 * it + 2).toInt(16).toByte() }

  private companion object {
    const val SETTLE_MS = 500L
  }
}
