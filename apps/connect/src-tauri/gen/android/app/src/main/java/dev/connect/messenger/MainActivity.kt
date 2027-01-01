package dev.connect.messenger

import android.Manifest.permission.POST_NOTIFICATIONS
import android.Manifest.permission.RECORD_AUDIO
import android.content.Intent
import android.content.res.Configuration
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.LayerDrawable
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import java.io.File

/** The only screen. The interface in it is a web page of the app. */
class MainActivity : TauriActivity() {
  private var webView: WebView? = null
  private var isChat = false
  private var onMicrophone: ((Boolean) -> Unit)? = null
  private val microphoneQuestion = registerForActivityResult(RequestPermission()) { isAllowed ->
    onMicrophone?.invoke(isAllowed)
    onMicrophone = null
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    current = this
    // The Rust side starts with the first activity of a process and goes on after its end.
    if (ConnectionService.isAppRunning) AppCore.openWindow() else AppCore.start(this)
    ConnectionService.isAppRunning = true
    keepClearOfBars(findViewById(android.R.id.content))
    if (BuildConfig.DEBUG && File(dataDir, "test-settings").hasLine("KEEP_SCREEN_ON=1")) {
      window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }
    showTheme()
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    this.webView = webView
  }

  /**
   * Opening the app from its icon closes the call screen, because this activity is
   * a single task. The call goes on, so its screen comes back. An invite stays on
   * the page, which asks about it.
   */
  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    if (intent.action != Intent.ACTION_VIEW) CallService.showAgain(this)
  }

  override fun onDestroy() {
    if (current === this) current = null
    super.onDestroy()
    // Nobody else ends the page. It would go on reading messages without a window.
    webView?.let { page ->
      (page.parent as? ViewGroup)?.removeView(page)
      page.destroy()
    }
    webView = null
  }

  /** Android asks at most twice and then remembers the answer. */
  fun askForNotices() {
    if (Build.VERSION.SDK_INT >= 33) ActivityCompat.requestPermissions(this, arrayOf(POST_NOTIFICATIONS), 1)
  }

  /** The answer comes at once if the user has refused for good. */
  fun askForMicrophone(answer: (Boolean) -> Unit) {
    onMicrophone = answer
    microphoneQuestion.launch(RECORD_AUDIO)
  }

  override fun onStart() {
    super.onStart()
    askBackFirst()
  }

  /** Also called for the first page, and by then all plugins are loaded. */
  override fun onWebViewHistoryChanged(webView: WebView) {
    super.onWebViewHistoryChanged(webView)
    askBackFirst()
  }

  /**
   * The callback that was added last is asked first. Tauri adds its own with the
   * plugins, and that one knows the history of the page but not its dialogs.
   */
  private fun askBackFirst() {
    back.remove()
    onBackPressedDispatcher.addCallback(this, back)
  }

  private val back = object : OnBackPressedCallback(true) {
    override fun handleOnBackPressed() = goBack()
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    showTheme()
    // A theme that was chosen in the app reaches the activity but not its views,
    // and the page would still see the old one when it asks for the theme.
    webView?.dispatchConfigurationChanged(resources.configuration)
  }

  /**
   * The interface closes what is open. If there is nothing, the app goes to the
   * background instead of ending, because messages arrive only while it runs.
   */
  private fun goBack() {
    val page = webView
    if (page == null) {
      moveTaskToBack(true)
      return
    }
    page.evaluateJavascript("window.connectBack?.() === true") { wasUsed ->
      if (wasUsed != "true") moveTaskToBack(true)
    }
  }

  /** Older webviews know neither the bars nor the keyboard, so the page never has to. */
  private fun keepClearOfBars(content: View) {
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val covered = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or
          WindowInsetsCompat.Type.displayCutout() or
          WindowInsetsCompat.Type.ime()
      )
      view.setPadding(covered.left, covered.top, covered.right, covered.bottom)
      showTheme()
      WindowInsetsCompat.CONSUMED
    }
  }

  /** As in `styles.css`: the list and a conversation stand side by side. */
  private fun isWide() = resources.configuration.screenWidthDp >= 820

  internal companion object {
    /** The one that lives, for the thread that draws. */
    var current: MainActivity? = null
      private set
  }

  private fun File.hasLine(line: String) = exists() && line in readLines()

  fun showHeading(ofChat: Boolean) {
    isChat = ofChat
    showTheme()
  }

  /** The heading of the page goes on behind the clock, and the page itself everywhere else. */
  private fun showTheme() {
    val night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
    val isLight = night != Configuration.UI_MODE_NIGHT_YES
    val look = Look.of(this)
    val page = ColorDrawable(ContextCompat.getColor(this, look.background))
    val bar = ColorDrawable(ContextCompat.getColor(this, if (isChat && !isWide()) look.chatBar else look.bar))
    val top = findViewById<View>(android.R.id.content).paddingTop
    // An `InsetDrawable` would also give the window a padding.
    window.decorView.background = LayerDrawable(arrayOf(bar, page)).apply { setLayerInset(1, 0, top, 0, 0) }
    WindowCompat.getInsetsController(window, window.decorView).apply {
      isAppearanceLightStatusBars = isLight
      isAppearanceLightNavigationBars = isLight
    }
  }
}
