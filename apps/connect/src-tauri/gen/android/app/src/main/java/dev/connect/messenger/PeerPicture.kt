package dev.connect.messenger

import android.graphics.SurfaceTexture
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * Decodes the pictures of the other person and draws them on a surface. The
 * surface may come and go; decoding goes on without one, because otherwise the
 * return to the screen would need a new keyframe.
 */
internal class PeerPicture(private val call: Long, private val resized: (PictureSize) -> Unit) {
  private val drawing = HandlerThread("call-decoder").apply { start() }
  private val drawer = Handler(drawing.looper)
  private val reader = Thread(::read, "call-picture")
  /** Android needs a surface at the start, even if there is nothing to see. */
  private val nowhereTexture = SurfaceTexture(false)
  private val nowhere = Surface(nowhereTexture)

  @Volatile private var isClosed = false
  /** The pictures have a format that nobody has agreed on. */
  private var isUnknown = false
  private val lock = Any()
  private var surface: Surface? = null
  private var decoder: Decoder? = null

  fun start() = reader.start()

  /** Without a surface the old one is not used any more when this returns. */
  fun setSurface(new: Surface?) = synchronized(lock) {
    surface = new
    decoder?.let { if (!it.show(new)) it.hasFailed = true }
    Unit
  }

  fun close() {
    isClosed = true
    reader.join(2000)
    synchronized(lock) {
      decoder?.close()
      decoder = null
    }
    drawing.quitSafely()
    nowhere.release()
    nowhereTexture.release()
  }

  private fun read() {
    val details = LongArray(3)
    while (!isClosed) {
      val length = CallCore.nextPicture(call, details)
      if (length == CallCore.GONE) return
      if (length == CallCore.NOTHING) continue
      val isKeyframe = details[0] == 1L
      try {
        decode(isKeyframe, VideoFormat.of(details[1]), details[2])
      } catch (error: Exception) {
        Log.w(TAG, "a picture could not be decoded", error)
        restart()
      }
    }
  }

  private fun decode(isKeyframe: Boolean, format: VideoFormat?, ageUs: Long) {
    if (isKeyframe && format == null) isUnknown = true else if (isKeyframe) isUnknown = false
    if (isUnknown) {
      // Another keyframe would not help.
      CallCore.takePicture(call, null)
      return
    }
    val current = synchronized(lock) {
      decoder?.takeIf { it.hasFailed || (isKeyframe && format != null && it.format != format) }?.let {
        it.close()
        decoder = null
      }
      if (decoder == null && isKeyframe && format != null) decoder = Decoder(format, surface)
      decoder
    }
    // Without a decoder, or if it takes no picture for so long, begin anew.
    val index = current?.free?.poll(STUCK_MS, TimeUnit.MILLISECONDS)
    val buffer = index?.let { current.codec.getInputBuffer(it) }
    if (index == null || buffer == null) return restart()
    val length = CallCore.takePicture(call, buffer)
    val timeUs = System.nanoTime() / 1000
    if (ageUs >= 0) {
      current.captured[timeUs] = timeUs - ageUs
      Timings.add("camera to arrived back", ageUs / 1000.0)
    }
    val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
    current.codec.queueInputBuffer(index, 0, maxOf(length, 0), timeUs, flags)
    if (length <= 0) restart()
  }

  private fun restart() {
    synchronized(lock) {
      decoder?.close()
      decoder = null
    }
    CallCore.takePicture(call, null)
    CallCore.pictureLost(call)
  }

  private inner class Decoder(val format: VideoFormat, surface: Surface?) {
    val codec: MediaCodec
    val free = LinkedBlockingQueue<Int>()
    /** By the time of a picture, when this phone captured it. For measurements. */
    val captured = java.util.concurrent.ConcurrentHashMap<Long, Long>()
    @Volatile var hasFailed = false
    @Volatile private var isShown = surface != null
    @Volatile private var isDone = false

    private val output = object : MediaCodec.Callback() {
      override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
        free.add(index)
      }

      override fun onOutputBufferAvailable(codec: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
        if (isDone) return
        try {
          // As soon as possible. The time is only needed to learn when that was.
          if (isShown) codec.releaseOutputBuffer(index, System.nanoTime())
          else codec.releaseOutputBuffer(index, false)
          Timings.add("arrived to decoded", System.nanoTime() / 1e6 - info.presentationTimeUs / 1e3)
        } catch (_: IllegalStateException) {
          // It was closed in the meantime.
        }
      }

      override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
        val size = format.shownSize()
        Timings.note("decoded", "${size.width}x${size.height}")
        resized(size)
      }

      override fun onError(codec: MediaCodec, error: MediaCodec.CodecException) {
        Log.w(TAG, "the decoder failed: ${error.diagnosticInfo}")
        hasFailed = true
      }
    }

    init {
      val info = requireNotNull(DeviceCodecs.find(format, false)) { "no decoder" }
      codec = MediaCodec.createByCodecName(info.name)
      try {
        codec.setCallback(output, drawer)
        val abilities = info.getCapabilitiesForType(format.mime)
        // The real size is in the keyframes and changes during the call.
        val settings = MediaFormat.createVideoFormat(format.mime, 1920, 1080).apply {
          setInteger(MediaFormat.KEY_PRIORITY, 0)
          setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, MOST_BYTES)
          if (abilities.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_AdaptivePlayback)) {
            setInteger(MediaFormat.KEY_MAX_WIDTH, 1920)
            setInteger(MediaFormat.KEY_MAX_HEIGHT, 1920)
          }
          if (Build.VERSION.SDK_INT >= 30 &&
            abilities.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
          ) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }
        codec.configure(settings, surface ?: nowhere, null, 0)
        if (BuildConfig.DEBUG) codec.setOnFrameRenderedListener(::rendered, drawer)
        codec.start()
      } catch (error: Exception) {
        codec.release()
        throw error
      }
      Log.i(TAG, "${info.name} decodes")
      Timings.note("decoder", info.name)
    }

    /** Returns `false` if the decoder does not go on with another surface. */
    fun show(surface: Surface?): Boolean = try {
      isShown = false
      codec.setOutputSurface(surface ?: nowhere)
      isShown = surface != null
      true
    } catch (error: Exception) {
      Log.w(TAG, "the decoder keeps its surface", error)
      false
    }

    fun close() {
      isDone = true
      codec.release()
    }

    private fun rendered(@Suppress("UNUSED_PARAMETER") codec: MediaCodec, timeUs: Long, shownNs: Long) {
      Timings.add("arrived to screen", shownNs / 1e6 - timeUs / 1e3)
      captured.remove(timeUs)?.let { Timings.add("camera to screen and back", shownNs / 1e6 - it / 1e3) }
    }
  }

  private companion object {
    const val TAG = "ConnectCall"
    /** `MAX_VIDEO_FRAME` of `connect-media`. */
    const val MOST_BYTES = 512 * 1024
    const val STUCK_MS = 500L

    /** Without the margins that a codec adds. */
    fun MediaFormat.shownSize(): PictureSize {
      if (!containsKey("crop-right") || !containsKey("crop-bottom")) {
        return PictureSize(getInteger(MediaFormat.KEY_WIDTH), getInteger(MediaFormat.KEY_HEIGHT))
      }
      return PictureSize(
        getInteger("crop-right") + 1 - getInteger("crop-left"),
        getInteger("crop-bottom") + 1 - getInteger("crop-top"),
      )
    }
  }
}
