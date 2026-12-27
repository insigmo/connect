package dev.connect.messenger

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.util.Range
import android.util.Size
import android.view.Surface
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs

/**
 * The camera, the user's own small picture and the encoder. The picture stays on
 * the graphics chip all the way.
 *
 * All functions may be called from any thread and return at once, except
 * [setOwn] without a surface and [close].
 */
internal class CameraFeed(context: Context, private val call: Long, private val failed: () -> Unit) {
  private val manager = context.getSystemService(CameraManager::class.java)
  private val thread = HandlerThread("call-camera").apply { start() }
  private val work = Handler(thread.looper)
  private val sending = HandlerThread("call-encoder").apply { start() }
  private val sender = Handler(sending.looper)

  private var painter: Painter? = null
  private var own: Painter.Canvas? = null
  private var target: Painter.Canvas? = null
  private var encoder: VideoEncoder? = null

  private var isOn = false
  private var isFront = true
  private var held = 0
  private var format: VideoFormat? = null
  private var wanted: Wanted? = null
  private var encoded: Encoded? = null
  private var pacer = Pacer()
  private var isBroken = false

  private var camera: Opened? = null
  /**
   * A camera opens or closes, which takes a moment. The next one has to wait,
   * because two cannot draw on the same surface.
   */
  private var isBusy = false

  /** What the call asks for. */
  private data class Wanted(val bitrate: Int, val lines: Int, val perSecond: Int)

  /** For which settings the encoder was made. */
  private data class Encoded(val format: VideoFormat, val size: PictureSize, val perSecond: Int)

  private class Opened(
    val device: CameraDevice,
    val surface: Surface,
    val size: Size,
    val traits: CameraCharacteristics,
  ) {
    var session: CameraCaptureSession? = null
    var isRunning = false
    var rate: Range<Int>? = null
    val isFront = traits[CameraCharacteristics.LENS_FACING] == CameraCharacteristics.LENS_FACING_FRONT
    /** The clock of the pictures runs on while the phone sleeps. */
    val isRealtime = traits[CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE] ==
      CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE_REALTIME
    /** The size is given as the sensor sees it, usually lying on its side. */
    val aspect = when (traits[CameraCharacteristics.SENSOR_ORIENTATION]) {
      90, 270 -> size.height.toFloat() / size.width
      else -> size.width.toFloat() / size.height
    }
  }

  fun setOn(on: Boolean, front: Boolean) = later {
    if (on == isOn && front == isFront) return@later
    isOn = on
    isFront = front
    reopen()
  }

  /** Where the user sees themselves, or `null` before the surface is destroyed. */
  fun setOwn(surface: Surface?, width: Int, height: Int) {
    val done = CountDownLatch(1)
    later {
      own?.let { painter?.forget(it) }
      own = surface?.let { ready().canvas(it, width, height) }
      done.countDown()
    }
    if (surface == null) done.await(1, TimeUnit.SECONDS)
  }

  /** How the phone is held, see [heldAngle]. */
  fun setHeld(angle: Int) = later {
    held = angle
    adjust()
  }

  fun setFormat(new: VideoFormat) = later {
    format = new
    isBroken = false
    adjust()
  }

  /** What to send from now on, or `null` for nothing. */
  fun setTarget(bitrate: Int, lines: Int, perSecond: Int) = later {
    wanted = if (bitrate > 0) Wanted(bitrate, lines, perSecond) else null
    adjust()
  }

  fun requestKeyframe() = later { encoder?.requestKeyframe() }

  fun close() {
    later {
      isOn = false
      reopen()
      own?.let { painter?.forget(it) }
      own = null
      stopEncoder()
      painter?.close()
      painter = null
    }
    thread.quitSafely()
    thread.join(2000)
    sending.quitSafely()
  }

  private fun later(task: () -> Unit) {
    work.post {
      try {
        task()
      } catch (error: Exception) {
        Log.w(TAG, "the camera failed", error)
        failed()
      }
    }
  }

  private fun ready() = painter ?: Painter().also { painter = it }

  // Camera

  /** Makes the camera fit to what is wanted, at once or when it has become free. */
  @SuppressLint("MissingPermission") // The engine turns it on only with the permission.
  private fun reopen() {
    if (isBusy) return
    camera?.let {
      camera = null
      isBusy = true
      // The end of it comes back to this function.
      it.device.close()
      it.surface.release()
      return
    }
    if (!isOn) return
    val (id, traits) = choose() ?: return failed()
    val texture = ready().camera
    val size = sizeOf(traits)
    texture.setDefaultBufferSize(size.width, size.height)
    texture.setOnFrameAvailableListener({ runCatching(::draw).onFailure { Log.w(TAG, "no picture", it) } }, work)
    val wantsFront = isFront
    isBusy = true
    manager.openCamera(id, object : CameraDevice.StateCallback() {
      override fun onOpened(device: CameraDevice) {
        // The user may have changed their mind.
        if (!isOn || isFront != wantsFront) return device.close()
        isBusy = false
        val opened = Opened(device, Surface(texture), size, traits)
        camera = opened
        start(opened)
      }

      override fun onClosed(device: CameraDevice) {
        isBusy = false
        reopen()
      }

      override fun onDisconnected(device: CameraDevice) = lost(device, "another app has it")

      override fun onError(device: CameraDevice, error: Int) = lost(device, "error $error")

      private fun lost(device: CameraDevice, reason: String) {
        Log.w(TAG, "the camera is gone: $reason")
        camera?.takeIf { it.device === device }?.let {
          camera = null
          it.surface.release()
        }
        // Not again by itself. The user can turn it on.
        isOn = false
        isBusy = true
        device.close()
        failed()
      }
    }, work)
  }

  @Suppress("DEPRECATION") // The replacement needs Android 9.
  private fun start(opened: Opened) {
    val callback = object : CameraCaptureSession.StateCallback() {
      override fun onConfigured(session: CameraCaptureSession) {
        if (camera !== opened) return
        opened.session = session
        run(opened)
      }

      override fun onConfigureFailed(session: CameraCaptureSession) {
        if (camera !== opened) return
        Log.w(TAG, "the camera refuses ${opened.size}")
        giveUp()
      }
    }
    try {
      opened.device.createCaptureSession(listOf(opened.surface), callback, work)
    } catch (error: Exception) {
      Log.w(TAG, "the camera does not start", error)
      giveUp()
    }
  }

  private fun giveUp() {
    isOn = false
    reopen()
    failed()
  }

  /** Begins, or changes the number of pictures per second. */
  private fun run(opened: Opened) {
    val session = opened.session ?: return
    val rate = rateOf(opened)
    if (opened.isRunning && rate == opened.rate) return
    opened.isRunning = true
    opened.rate = rate
    val request = opened.device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
      addTarget(opened.surface)
      rate?.let { set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, it) }
      set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
      // Steadying holds pictures back.
      set(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)
    }
    session.setRepeatingRequest(request.build(), null, work)
    Timings.note("camera", "${opened.size} $rate")
  }

  private fun choose(): Pair<String, CameraCharacteristics>? {
    val facing = if (isFront) CameraCharacteristics.LENS_FACING_FRONT else CameraCharacteristics.LENS_FACING_BACK
    val all = manager.cameraIdList.map { it to manager.getCameraCharacteristics(it) }
    return all.find { it.second[CameraCharacteristics.LENS_FACING] == facing } ?: all.firstOrNull()
  }

  /** 1920 x 1080 if there is such a size, otherwise the nearest one. */
  private fun sizeOf(traits: CameraCharacteristics): Size {
    val sizes = traits[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP]
      ?.getOutputSizes(SurfaceTexture::class.java)
      .orEmpty()
    return sizes.minByOrNull { abs(it.width - 1920) + 2 * abs(it.height - 1080) } ?: Size(1280, 720)
  }

  private fun rateOf(opened: Opened): Range<Int>? {
    val ranges = opened.traits[CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES].orEmpty()
    val shortest = opened.traits[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP]
      ?.getOutputMinFrameDuration(SurfaceTexture::class.java, opened.size) ?: 0L
    val isFast = (wanted?.perSecond ?: 30) > 30 && shortest <= 1_000_000_000L / 59
    val most = if (isFast) 60 else 30
    // In the dark the camera may take fewer pictures, which are brighter.
    return ranges.filter { it.upper == most }.minByOrNull { if (isFast) -it.lower else abs(it.lower - 15) }
  }

  // Encoder

  /** Makes the encoder fit to what is wanted. */
  private fun adjust() {
    camera?.let { run(it) }
    val (format, wanted) = Pair(format, wanted)
    if (format == null || wanted == null || isBroken) return stopEncoder()
    val size = pictureSize(wanted.lines, held % 180 == 0)
    val needed = Encoded(format, size, wanted.perSecond)
    if (needed == encoded) {
      encoder?.setBitrate(wanted.bitrate)
      return
    }
    stopEncoder()
    val made = try {
      VideoEncoder(call, format, size, wanted.perSecond, wanted.bitrate, sender) { later { broken() } }
    } catch (error: Exception) {
      Log.w(TAG, "no encoder for $needed", error)
      return broken()
    }
    encoder = made
    target = ready().canvas(made.surface, size.width, size.height)
    encoded = needed
    pacer = Pacer()
  }

  private fun broken() {
    stopEncoder()
    // Until the next call, so that a bad codec does not start again and again.
    isBroken = true
    failed()
  }

  private fun stopEncoder() {
    target?.let { painter?.forget(it) }
    target = null
    encoder?.close()
    encoder = null
    encoded = null
  }

  private fun draw() {
    val painter = painter ?: return
    // Also while no camera is open: Android announces no other picture as long as one waits.
    val taken = painter.nextPicture()
    val opened = camera ?: return
    val now = if (opened.isRealtime) SystemClock.elapsedRealtimeNanos() else System.nanoTime()
    val age = (now - taken).takeIf { it in 0..MOST_AGE_NS } ?: 0L
    // The camera shows the user a mirror. Others see them as they are.
    own?.let { painter.draw(it, opened.aspect, 0, false, null) }
    val (target, encoded) = Pair(target ?: return, encoded ?: return)
    if (!pacer.isDue(taken, encoded.perSecond) || CallCore.videoReady(call) != 1) return
    val turn = turnFor(held, opened.isFront)
    painter.draw(target, opened.aspect, turn, opened.isFront, System.nanoTime() - age)
    Timings.add("camera to drawn", (now - taken) / 1e6)
  }

  companion object {
    private const val TAG = "ConnectCall"
    private const val MOST_AGE_NS = 1_000_000_000L

    /** Whether the front camera takes 60 full pictures per second. */
    fun isFast(context: Context): Boolean = try {
      val manager = context.getSystemService(CameraManager::class.java)
      val front = manager.cameraIdList.map(manager::getCameraCharacteristics)
        .find { it[CameraCharacteristics.LENS_FACING] == CameraCharacteristics.LENS_FACING_FRONT }
      val shortest = front?.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        ?.getOutputMinFrameDuration(SurfaceTexture::class.java, Size(1920, 1080)) ?: 0L
      val ranges = front?.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES).orEmpty()
      shortest in 1..1_000_000_000L / 59 && ranges.any { it.upper == 60 }
    } catch (error: Exception) {
      Log.w(TAG, "the cameras do not answer", error)
      false
    }
  }
}
