package dev.connect.messenger

import android.Manifest.permission.CAMERA
import android.Manifest.permission.RECORD_AUDIO
import android.content.Context
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface
import androidx.core.content.ContextCompat

/** What the call screen shows. */
internal data class CallState(
  val stage: Stage,
  val isMuted: Boolean = false,
  /** What the user wants; the camera also rests while the screen is hidden. */
  val isCameraOn: Boolean,
  val isFrontCamera: Boolean = true,
  val route: Route,
  val hasPeerVideo: Boolean = false,
  val isPeerMuted: Boolean = false,
  /** What they want; without [hasPeerVideo] the connection is too slow for it. */
  val isPeerCameraOn: Boolean = false,
  /** The user keeps what is heard; the other side is told. */
  val isRecording: Boolean = false,
  val isPeerRecording: Boolean = false,
  /** Their app can show that the user records. */
  val canRecord: Boolean = false,
  val isInterrupted: Boolean = false,
  /** The devices have a video format in common. */
  val canVideo: Boolean = true,
  val peerPicture: PictureSize? = null,
  /** By the clock of [SystemClock.elapsedRealtime]. */
  val since: Long? = null,
  val path: Long = 0,
  val roundTripMs: Long = -1,
)

/**
 * A call with its camera, codecs and sound. It lives in [CallService] and not in
 * the screen, so that the call goes on without one. Belongs to the thread that
 * draws.
 */
internal class CallEngine(
  context: Context,
  val id: Long,
  val name: String,
  val isVideoCall: Boolean,
) {
  val appContext: Context = context.applicationContext
  private val context = appContext
  private val main = Handler(Looper.getMainLooper())
  private val events = Thread(::listen, "call-events")
  private val camera = CameraFeed(context, id) { main.post { cameraFailed() } }
  private val picture = PeerPicture(id) { size -> main.post { change { copy(peerPicture = size) } } }
  private val routes = SoundRoutes(
    context,
    wantsSpeaker = isVideoCall,
    held = { sound?.isHeld = it },
    changed = { change { copy(route = it) } },
  )
  private var sound: CallSound? = null
  /** Between small packets the radio of a phone sleeps, which delays sound by up to 100 ms. */
  private val radio = context.getSystemService(WifiManager::class.java).let { wifi ->
    wakefulRadio().map { mode -> wifi.createWifiLock(mode, "connect:call").apply { setReferenceCounted(false) } }
  }
  private var isVisible = false
  private var isClosed = false
  /** Whether the messenger was told that the camera is on. */
  private var toldCamera: Boolean? = null

  /** Called after every change of [state]. */
  var watcher: (() -> Unit)? = null
  /** Called for every new stage. */
  var moved: ((Stage) -> Unit)? = null
  /** Called once, when the call is over. */
  var ended: (() -> Unit)? = null

  var state = CallState(
    Stage.CALLING,
    isCameraOn = isVideoCall,
    route = if (isVideoCall) Route.SPEAKER else Route.EARPIECE,
  )
    private set

  fun start() {
    events.start()
    picture.start()
    applyCamera()
  }

  // What the user does

  fun answer() {
    CallCore.act(id, if (state.isCameraOn) CallCore.ANSWER_WITH_VIDEO else CallCore.ANSWER)
  }

  fun hangUp() {
    if (isClosed) return
    CallCore.act(id, CallCore.HANG_UP)
    // At once, without waiting for anybody.
    setStage(Stage.HUNG_UP)
  }

  fun setMuted(on: Boolean) {
    sound?.isMuted = on
    change { copy(isMuted = on) }
    CallCore.act(id, if (on) CallCore.MUTE else CallCore.UNMUTE)
  }

  /** The screen shows it once the other side has been told. */
  fun setRecording(on: Boolean) {
    CallCore.act(id, if (on) CallCore.RECORD else CallCore.STOP_RECORD)
  }

  fun setCameraOn(on: Boolean) {
    change { copy(isCameraOn = on) }
    applyCamera()
  }

  fun switchCamera() {
    change { copy(isFrontCamera = !isFrontCamera) }
    applyCamera()
  }

  fun setSpeaker(on: Boolean) = routes.setSpeaker(on)

  /** The user has answered the question for a permission. */
  fun permissionsChanged() {
    sound?.mayRecord = may(RECORD_AUDIO)
    if (state.isCameraOn && !may(CAMERA)) change { copy(isCameraOn = false) }
    applyCamera()
  }

  // What the screen does

  /** Nobody is filmed while the screen is hidden. The sound goes on. */
  fun setVisible(visible: Boolean) {
    isVisible = visible
    applyCamera()
  }

  fun setOwnSurface(surface: Surface?, width: Int, height: Int) {
    if (!isClosed) camera.setOwn(surface, width, height)
  }

  fun setPeerSurface(surface: Surface?) = picture.setSurface(surface)

  fun setHeld(angle: Int) = camera.setHeld(angle)

  /** Asks for new numbers. */
  fun refresh() {
    val numbers = LongArray(2)
    if (isClosed || CallCore.stats(id, numbers) == CallCore.GONE) return
    change { copy(path = numbers[0], roundTripMs = numbers[1]) }
  }

  fun may(permission: String) =
    ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED

  // What happens

  private fun listen() {
    val details = LongArray(8)
    while (true) {
      when (CallCore.nextEvent(id, details)) {
        CallCore.GONE -> {
          main.post { setStage(Stage.HUNG_UP) }
          return
        }
        CallCore.VIEW -> {
          val stage = Stage.of(details[0])
          val flags = details.drop(1).map { it == 1L }
          val (isMuted, isInterrupted, canVideo, isCameraOn) = flags
          val (isRecording, isPeerRecording, canRecord) = flags.drop(4)
          main.post {
            change {
              copy(
                isPeerMuted = isMuted,
                isPeerCameraOn = isCameraOn,
                isInterrupted = isInterrupted,
                isRecording = isRecording,
                isPeerRecording = isPeerRecording,
                canRecord = canRecord,
              )
            }
            setStage(stage)
            // Before the answer nobody knows.
            if (stage == Stage.ACTIVE) allowVideo(canVideo)
          }
          if (stage.isOver) return
        }
        CallCore.CONNECTED -> {
          VideoFormat.of(details[0])?.let(camera::setFormat)
          main.post(::connected)
        }
        CallCore.ENCODER -> camera.setTarget(details[0].toInt(), details[1].toInt(), details[2].toInt())
        CallCore.KEYFRAME -> camera.requestKeyframe()
        CallCore.PEER_VIDEO -> {
          val isOn = details[0] == 1L
          main.post { change { copy(hasPeerVideo = isOn) } }
        }
      }
    }
  }

  private fun connected() {
    if (isClosed) return
    if (state.since == null) change { copy(since = SystemClock.elapsedRealtime()) }
    // An answer decides about the camera as well, so it is told again.
    toldCamera = null
    applyCamera()
    if (sound != null) return
    radio.forEach { it.acquire() }
    routes.open()
    sound = CallSound(id).apply {
      isMuted = state.isMuted
      mayRecord = may(RECORD_AUDIO)
      start()
    }
  }

  private fun allowVideo(canVideo: Boolean) {
    change { copy(canVideo = canVideo, isCameraOn = isCameraOn && canVideo) }
    applyCamera()
  }

  private fun applyCamera() {
    if (isClosed) return
    // Nobody is filmed before they have answered.
    val on = state.isCameraOn && isVisible && state.stage != Stage.INCOMING && may(CAMERA)
    camera.setOn(on, state.isFrontCamera)
    if (on == toldCamera) return
    toldCamera = on
    CallCore.act(id, if (on) CallCore.CAMERA_ON else CallCore.CAMERA_OFF)
  }

  private fun cameraFailed() {
    if (isClosed) return
    change { copy(isCameraOn = false) }
    applyCamera()
  }

  private fun setStage(stage: Stage) {
    if (isClosed) return
    val isNew = stage != state.stage
    change { copy(stage = stage) }
    if (isNew) moved?.invoke(stage)
    if (stage.isOver) close()
  }

  private fun close() {
    isClosed = true
    radio.forEach { it.release() }
    ended?.invoke()
    // The threads end by themselves within a moment, which the screen should not
    // wait for.
    Thread {
      sound?.close()
      camera.close()
      picture.close()
      main.post(routes::close)
    }.start()
  }

  /**
   * Low latency works only while the app is in front and the screen is on. Until Android 13
   * the older mode helps in the background. Since Android 14 nothing does.
   */
  @Suppress("DEPRECATION")
  private fun wakefulRadio() = buildList {
    if (Build.VERSION.SDK_INT >= 29) add(WifiManager.WIFI_MODE_FULL_LOW_LATENCY)
    if (Build.VERSION.SDK_INT < 34) add(WifiManager.WIFI_MODE_FULL_HIGH_PERF)
  }

  private inline fun change(new: CallState.() -> CallState) {
    val next = state.new()
    if (next == state) return
    state = next
    watcher?.invoke()
  }
}
