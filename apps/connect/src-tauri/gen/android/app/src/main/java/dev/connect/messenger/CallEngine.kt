package dev.connect.messenger

import android.Manifest.permission.CAMERA
import android.Manifest.permission.RECORD_AUDIO
import android.content.Context
import android.content.pm.PackageManager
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
  private val context: Context,
  val id: Long,
  val name: String,
  val isVideoCall: Boolean,
) {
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
  private var isVisible = false
  private var isClosed = false

  /** Called after every change of [state]. */
  var watcher: (() -> Unit)? = null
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
    CallCore.act(id, CallCore.ANSWER)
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
    val details = LongArray(4)
    while (true) {
      when (CallCore.nextEvent(id, details)) {
        CallCore.GONE -> {
          main.post { setStage(Stage.HUNG_UP) }
          return
        }
        CallCore.STAGE -> {
          val stage = Stage.of(details[0])
          main.post { setStage(stage) }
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
    applyCamera()
    if (sound != null) return
    routes.open()
    sound = CallSound(id).apply {
      isMuted = state.isMuted
      mayRecord = may(RECORD_AUDIO)
      start()
    }
  }

  private fun applyCamera() {
    if (isClosed) return
    val on = state.isCameraOn && isVisible && may(CAMERA)
    camera.setOn(on, state.isFrontCamera)
    CallCore.setVideoOn(id, on)
  }

  private fun cameraFailed() {
    if (isClosed) return
    change { copy(isCameraOn = false) }
    applyCamera()
  }

  private fun setStage(stage: Stage) {
    if (isClosed) return
    change { copy(stage = stage) }
    if (stage.isOver) close()
  }

  private fun close() {
    isClosed = true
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

  private inline fun change(new: CallState.() -> CallState) {
    val next = state.new()
    if (next == state) return
    state = next
    watcher?.invoke()
  }
}
