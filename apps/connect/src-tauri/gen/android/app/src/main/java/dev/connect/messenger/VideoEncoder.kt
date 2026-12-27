package dev.connect.messenger

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer

/** The formats of video. The numbers are those of `calls/bridge.rs`. */
internal enum class VideoFormat(val number: Long, val mime: String, val label: String) {
  H265(1, MediaFormat.MIMETYPE_VIDEO_HEVC, "h265"),
  H264(2, MediaFormat.MIMETYPE_VIDEO_AVC, "h264");

  companion object {
    fun of(number: Long) = entries.find { it.number == number }
  }
}

/**
 * The codecs of the device. This app contains none of its own. H.265 is used only
 * if a chip does the work, because a processor would not keep up. H.264 may also
 * come from the software of Android.
 */
internal object DeviceCodecs {
  private val all by lazy { MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.toList() }

  fun find(format: VideoFormat, isEncoder: Boolean): MediaCodecInfo? {
    val usable = all.filter { it.isEncoder == isEncoder && format.mime in it.supportedTypes }
    return usable.find(::isHardware) ?: usable.firstOrNull { format == VideoFormat.H264 }
  }

  /** What the device both encodes and decodes, the best one first. */
  fun formats() = VideoFormat.entries.filter { find(it, true) != null && find(it, false) != null }

  /** Lines and pictures per second of the best picture that the device manages both ways at once. */
  fun best(format: VideoFormat, isCameraFast: Boolean): Pair<Int, Int> {
    val codecs = listOfNotNull(find(format, true), find(format, false))
    val steps = listOf(Pair(1080, 60), Pair(1080, 30), Pair(720, 30), Pair(540, 30), Pair(360, 30))
    return steps.firstOrNull { (lines, perSecond) ->
      val isPossible = perSecond <= 30 || isCameraFast
      isPossible && codecs.all { codec ->
        val abilities = codec.getCapabilitiesForType(format.mime).videoCapabilities
        listOf(true, false).all { isTall ->
          val size = pictureSize(lines, isTall)
          abilities?.areSizeAndRateSupported(size.width, size.height, perSecond.toDouble()) == true
        }
      }
    } ?: Pair(180, 15)
  }

  private fun isHardware(codec: MediaCodecInfo) =
    if (Build.VERSION.SDK_INT >= 29) codec.isHardwareAccelerated
    else !codec.name.startsWith("OMX.google.") && !codec.name.startsWith("c2.android.")
}

/**
 * Encodes what is drawn on [surface] and sends it. The size and the number of
 * pictures per second are fixed; for others a new encoder is needed.
 *
 * `handler` belongs to the thread that sends.
 */
internal class VideoEncoder(
  private val call: Long,
  format: VideoFormat,
  private val size: PictureSize,
  perSecond: Int,
  private var bitrate: Int,
  handler: Handler,
  private val failed: () -> Unit,
) {
  private val codec: MediaCodec
  val surface: Surface
  /** What a decoder has to know before the first picture. Sent with every keyframe. */
  private var parameters = ByteArray(0)
  private var keyframe: ByteBuffer = ByteBuffer.allocateDirect(FIRST_KEYFRAME)
  @Volatile private var isClosed = false

  private val output = object : MediaCodec.Callback() {
    override fun onInputBufferAvailable(codec: MediaCodec, index: Int) = Unit

    override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) = Unit

    override fun onOutputBufferAvailable(codec: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
      if (isClosed) return
      try {
        codec.getOutputBuffer(index)?.let { send(it, info) }
        codec.releaseOutputBuffer(index, false)
      } catch (_: IllegalStateException) {
        // It was closed in the meantime.
      }
    }

    override fun onError(codec: MediaCodec, error: MediaCodec.CodecException) {
      Log.w(TAG, "the encoder failed: ${error.diagnosticInfo}")
      if (!isClosed) failed()
    }
  }

  init {
    val info = requireNotNull(DeviceCodecs.find(format, true)) { "no encoder" }
    codec = MediaCodec.createByCodecName(info.name)
    try {
      codec.setCallback(output, handler)
      val encoder = info.getCapabilitiesForType(format.mime).encoderCapabilities
      val settings = MediaFormat.createVideoFormat(format.mime, size.width, size.height).apply {
        setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
        setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
        setInteger(MediaFormat.KEY_FRAME_RATE, perSecond)
        // Only when the call asks for one.
        setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 24 * 60 * 60)
        setInteger(MediaFormat.KEY_PRIORITY, 0)
        setInteger(MediaFormat.KEY_LATENCY, 1)
        if (Build.VERSION.SDK_INT >= 29) setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
        if (encoder?.isBitrateModeSupported(CONSTANT) == true) setInteger(MediaFormat.KEY_BITRATE_MODE, CONSTANT)
        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
        setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
      }
      codec.configure(settings, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
      surface = codec.createInputSurface()
      codec.start()
    } catch (error: Exception) {
      codec.release()
      throw error
    }
    Log.i(TAG, "${info.name} encodes ${size.width}x${size.height} at $perSecond per second")
    Timings.note("encoder", info.name)
  }

  fun setBitrate(bits: Int) {
    if (bits == bitrate) return
    bitrate = bits
    change(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bits)
  }

  fun requestKeyframe() = change(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)

  /** Nothing may be drawn on the surface any more. */
  fun close() {
    isClosed = true
    codec.release()
    surface.release()
  }

  private fun change(key: String, value: Int) {
    try {
      codec.setParameters(Bundle().apply { putInt(key, value) })
    } catch (error: IllegalStateException) {
      Log.w(TAG, "the encoder ignores $key", error)
    }
  }

  private fun send(buffer: ByteBuffer, info: MediaCodec.BufferInfo) {
    buffer.position(info.offset).limit(info.offset + info.size)
    if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
      parameters = ByteArray(info.size).also { buffer.get(it) }
      return
    }
    if (info.size == 0) return
    val ageUs = System.nanoTime() / 1000 - info.presentationTimeUs
    Timings.add("camera to encoded", ageUs / 1000.0)
    if (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME == 0) {
      CallCore.sendPicture(call, buffer.slice(), info.size, false, ageUs)
      return
    }
    val length = parameters.size + info.size
    if (keyframe.capacity() < length) keyframe = ByteBuffer.allocateDirect(length * 2)
    keyframe.clear()
    keyframe.put(parameters).put(buffer)
    Timings.add("keyframe, KB", length / 1000.0)
    CallCore.sendPicture(call, keyframe, length, true, ageUs)
  }

  private companion object {
    const val TAG = "ConnectCall"
    const val CONSTANT = MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR
    const val FIRST_KEYFRAME = 128 * 1024
  }
}
