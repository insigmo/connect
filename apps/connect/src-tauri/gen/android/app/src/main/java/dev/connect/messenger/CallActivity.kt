package dev.connect.messenger

import android.Manifest.permission.CAMERA
import android.Manifest.permission.RECORD_AUDIO
import android.content.Context
import android.content.Intent
import android.graphics.Outline
import android.graphics.SurfaceTexture
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.OrientationEventListener
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.TextureView
import android.view.View
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import androidx.activity.addCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isVisible

/**
 * The call screen, above the web page of the app. It shows the state of the
 * [CallEngine] and passes on what the user presses. Its look follows
 * `docs/mockups/index.html`.
 */
class CallActivity : AppCompatActivity() {
  private val main = Handler(Looper.getMainLooper())
  private var call: CallEngine? = null
  private val showing = ::show
  private var held = 0
  private lateinit var turning: OrientationEventListener
  private val everySecond = object : Runnable {
    override fun run() {
      call?.refresh()
      showTime()
      main.postDelayed(this, 1000)
    }
  }

  private val questions = registerForActivityResult(RequestMultiplePermissions()) {
    call?.permissionsChanged()
    // Only now Android lets the service use the microphone in the background.
    if (call?.may(RECORD_AUDIO) == true) CallService.refresh(this)
    if (isAnswering) call?.answer()
    isAnswering = false
  }
  private var isAnswering = false

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    val call = CallService.engine
    this.call = call
    if (call == null) {
      // The call has ended in the meantime.
      finish()
      return
    }
    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    setContentView(R.layout.activity_call)
    ViewCompat.setOnApplyWindowInsetsListener(find(R.id.call_root)) { view, insets ->
      val covered = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      view.setPadding(covered.left, covered.top, covered.right, covered.bottom)
      WindowInsetsCompat.CONSUMED
    }
    // Leaving the screen is not hanging up. The app comes back with this screen.
    onBackPressedDispatcher.addCallback(this) { moveTaskToBack(true) }

    find<TextView>(R.id.call_name).text = call.name
    press(R.id.call_mute) { it.setMuted(!it.state.isMuted) }
    press(R.id.call_camera) { toggleCamera(it) }
    press(R.id.call_switch) { it.switchCamera() }
    press(R.id.call_speaker) { it.setSpeaker(it.state.route != Route.SPEAKER) }
    press(R.id.call_end) { it.hangUp() }
    press(R.id.call_decline) { it.hangUp() }
    press(R.id.call_answer) { answer(it) }
    preparePictures(call)
    turning = object : OrientationEventListener(this) {
      override fun onOrientationChanged(angle: Int) {
        if (angle == ORIENTATION_UNKNOWN) return
        val now = heldAngle(angle, held)
        if (now != held) call.setHeld(now)
        held = now
      }
    }
    if (BuildConfig.DEBUG) shown = this
    call.watcher = showing
    show()
    if (savedInstanceState == null && call.state.stage != Stage.INCOMING) ask(call)
  }

  override fun onStart() {
    super.onStart()
    call?.setVisible(true)
    if (call != null && turning.canDetectOrientation()) turning.enable()
    main.post(everySecond)
  }

  override fun onStop() {
    super.onStop()
    main.removeCallbacks(everySecond)
    if (call != null) turning.disable()
    call?.setVisible(false)
  }

  override fun onDestroy() {
    super.onDestroy()
    if (shown === this) shown = null
    if (call?.watcher === showing) call?.watcher = null
  }

  // Permissions

  /** Asks for what the call needs and the user has not decided yet. */
  private fun ask(call: CallEngine, wantsCamera: Boolean = call.state.isCameraOn) {
    val needed = listOfNotNull(RECORD_AUDIO, if (wantsCamera) CAMERA else null)
    val missing = needed.filterNot(call::may)
    if (missing.isEmpty()) call.permissionsChanged() else questions.launch(missing.toTypedArray())
  }

  private fun answer(call: CallEngine) {
    isAnswering = listOfNotNull(RECORD_AUDIO, if (call.state.isCameraOn) CAMERA else null).any { !call.may(it) }
    if (isAnswering) ask(call) else call.answer()
  }

  private fun toggleCamera(call: CallEngine) {
    val on = !call.state.isCameraOn
    call.setCameraOn(on)
    if (on) ask(call, true)
  }

  // Pictures

  private fun preparePictures(call: CallEngine) {
    find<SurfaceView>(R.id.call_peer).holder.addCallback(object : SurfaceHolder.Callback {
      override fun surfaceCreated(holder: SurfaceHolder) = call.setPeerSurface(holder.surface)

      override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit

      override fun surfaceDestroyed(holder: SurfaceHolder) = call.setPeerSurface(null)
    })
    find<View>(R.id.call_stage).addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> placePeer() }

    find<TextureView>(R.id.call_own).surfaceTextureListener = object : TextureView.SurfaceTextureListener {
      private var surface: Surface? = null

      override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
        surface = Surface(texture).also { call.setOwnSurface(it, width, height) }
      }

      override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) {
        call.setOwnSurface(surface, width, height)
      }

      override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
        call.setOwnSurface(null, 0, 0)
        surface?.release()
        surface = null
        return true
      }

      override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
    }
    val radius = resources.getDimension(R.dimen.call_own_radius)
    find<View>(R.id.call_own_frame).apply {
      clipToOutline = true
      outlineProvider = object : ViewOutlineProvider() {
        override fun getOutline(view: View, outline: Outline) =
          outline.setRoundRect(0, 0, view.width, view.height, radius)
      }
    }
  }

  private fun placePeer() {
    val picture = call?.state?.peerPicture ?: return
    val stage = find<View>(R.id.call_stage)
    if (stage.width == 0) return
    val size = shownSize(picture, stage.width, stage.height)
    val view = find<View>(R.id.call_peer)
    val now = view.layoutParams as FrameLayout.LayoutParams
    if (now.width == size.width && now.height == size.height) return
    view.post {
      view.layoutParams = now.apply {
        width = size.width
        height = size.height
      }
    }
  }

  // State

  private fun show() {
    val call = call ?: return
    val state = call.state
    if (state.stage.isOver) {
      find<View>(R.id.call_controls).isEnabled = false
      find<TextView>(R.id.call_path).setText(ending(state.stage))
      find<TextView>(R.id.call_details).isVisible = false
      find<View>(R.id.call_path_icon).isVisible = false
      CallService.setAtEar(false)
      // Long enough to read why, unless the user knows it.
      main.postDelayed(::finish, if (state.stage == Stage.HUNG_UP) 300 else 2500)
      return
    }
    val isIncoming = state.stage == Stage.INCOMING
    find<View>(R.id.call_controls).isVisible = !isIncoming
    find<View>(R.id.call_incoming).isVisible = isIncoming

    toggle(R.id.call_mute, state.isMuted)
    toggle(R.id.call_camera, !state.isCameraOn)
    toggle(R.id.call_speaker, state.route == Route.SPEAKER)
    find<View>(R.id.call_switch).isEnabled = state.isCameraOn

    find<View>(R.id.call_own_frame).isVisible = state.isCameraOn && !isIncoming
    val hasPicture = state.hasPeerVideo && state.peerPicture != null
    // It keeps its surface, because a decoder may need it any moment.
    find<View>(R.id.call_no_peer).isVisible = !hasPicture
    find<TextView>(R.id.call_initial).text = call.name.trim().take(1).uppercase()
    placePeer()
    showPath(state, call.isVideoCall)
    showTime()
    val isAtEar = state.stage == Stage.ACTIVE && state.route == Route.EARPIECE && !state.isCameraOn && !hasPicture
    CallService.setAtEar(isAtEar)
  }

  private fun showPath(state: CallState, isVideoCall: Boolean) {
    val isKnown = state.stage == Stage.ACTIVE && state.path != 0L && state.roundTripMs >= 0
    val isDirect = state.path == CallCore.DIRECT
    find<TextView>(R.id.call_path).setText(
      when {
        state.stage == Stage.CALLING -> R.string.call_calling
        state.stage == Stage.RINGING -> R.string.call_ringing
        state.stage == Stage.INCOMING -> if (isVideoCall) R.string.call_incoming_video else R.string.call_incoming
        !isKnown -> R.string.call_connecting
        isDirect -> R.string.call_direct
        else -> R.string.call_server
      }
    )
    find<ImageView>(R.id.call_path_icon).apply {
      isVisible = isKnown
      setImageResource(if (isDirect) R.drawable.call_direct else R.drawable.call_server)
    }
    find<TextView>(R.id.call_details).apply {
      isVisible = isKnown
      val lines = state.peerPicture?.takeIf { state.hasPeerVideo }?.let { minOf(it.width, it.height) }
      text = if (lines == null) getString(R.string.call_delay, state.roundTripMs)
      else getString(R.string.call_picture_and_delay, lines, state.roundTripMs)
    }
  }

  private fun showTime() {
    val since = call?.state?.since
    val view = find<TextView>(R.id.call_time)
    view.isVisible = since != null
    if (since == null) return
    val seconds = (SystemClock.elapsedRealtime() - since) / 1000
    view.text = android.text.format.DateUtils.formatElapsedTime(seconds)
  }

  private fun ending(stage: Stage) = when (stage) {
    Stage.DECLINED -> R.string.call_declined
    Stage.BUSY -> R.string.call_busy
    Stage.NO_ANSWER -> R.string.call_no_answer
    Stage.UNREACHABLE -> R.string.call_unreachable
    Stage.LOST -> R.string.call_lost
    else -> R.string.call_over
  }

  private fun toggle(id: Int, isOn: Boolean) {
    val button = find<View>(id)
    button.isActivated = isOn
    ViewCompat.setStateDescription(button, getString(if (isOn) R.string.state_on else R.string.state_off))
  }

  private fun press(id: Int, action: (CallEngine) -> Unit) {
    find<View>(id).setOnClickListener { call?.takeUnless { it.state.stage.isOver }?.let(action) }
  }

  private fun <T : View> find(id: Int): T = findViewById(id)

  companion object {
    /** For tests with a development build. */
    internal var shown: CallActivity? = null
      private set

    fun intent(context: Context): Intent =
      Intent(context, CallActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
  }
}
