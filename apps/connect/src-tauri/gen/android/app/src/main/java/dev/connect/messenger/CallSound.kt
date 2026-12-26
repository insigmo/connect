package dev.connect.messenger

import android.annotation.SuppressLint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTimestamp
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AudioEffect
import android.media.audiofx.NoiseSuppressor
import android.os.Process
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Microphone and loudspeaker, 20 ms at a time. The phone removes the echo of the
 * loudspeaker and the noise of the room; Opus is on the Rust side.
 */
internal class CallSound(private val call: Long) {
  /** The user does not want to be heard. */
  @Volatile var isMuted = false
  /** Another app, for example an ordinary phone call, has the sound now. */
  @Volatile var isHeld = false
  /** Android refuses the microphone without the permission. */
  @Volatile var mayRecord = false

  @Volatile private var isClosed = false
  private val session: Int
  private val track: AudioTrack
  private val recording = Thread(::record, "call-microphone")
  private val playing = Thread(::play, "call-loudspeaker")

  init {
    val attributes = AudioAttributes.Builder()
      .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
      .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
      .build()
    val format = AudioFormat.Builder()
      .setSampleRate(CallCore.SOUND_RATE)
      .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
      .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
      .build()
    val least = AudioTrack.getMinBufferSize(
      CallCore.SOUND_RATE, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT
    )
    track = AudioTrack.Builder()
      .setAudioAttributes(attributes)
      .setAudioFormat(format)
      .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
      .setBufferSizeInBytes(maxOf(least, FRAME_BYTES))
      .setSessionId(AudioManager.AUDIO_SESSION_ID_GENERATE)
      .build()
    session = track.audioSessionId
    // Everything in the buffer is heard later. It grows if the phone is too slow.
    track.setBufferSizeInFrames(FIRST_BUFFER)
  }

  fun start() {
    recording.start()
    playing.start()
  }

  fun close() {
    isClosed = true
    recording.join(1000)
    playing.join(1000)
    track.release()
  }

  private fun play() {
    Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
    val samples = direct()
    val heard = AudioTimestamp()
    var written = 0L
    var underruns = 0
    var frames = 0
    track.play()
    while (!isClosed) {
      samples.clear()
      if (CallCore.playSound(call, samples) == CallCore.GONE) break
      if (isHeld) silence(samples)
      if (track.write(samples, FRAME_BYTES, AudioTrack.WRITE_BLOCKING) < 0) break
      written += CallCore.SOUND_FRAME
      frames += 1
      if (frames % 50 != 0) continue
      // Every second: more room if the phone is too slow, and how late we are.
      if (track.underrunCount > underruns) {
        underruns = track.underrunCount
        track.setBufferSizeInFrames(track.bufferSizeInFrames + CallCore.SOUND_FRAME / 2)
      }
      Timings.note("sound buffer", "${track.bufferSizeInFrames} samples, $underruns gaps, mode ${track.performanceMode}")
      if (track.getTimestamp(heard)) {
        val now = heard.framePosition + (System.nanoTime() - heard.nanoTime) * CallCore.SOUND_RATE / SECOND
        val delayUs = (written - now) * 1_000_000 / CallCore.SOUND_RATE
        CallCore.setOutputDelay(call, delayUs.coerceIn(0, 1_000_000))
        Timings.add("sound given to heard", delayUs / 1000.0)
      }
    }
    track.stop()
  }

  private fun record() {
    Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
    var microphone: Microphone? = null
    val nextSilence = Pauses()
    while (!isClosed) {
      if (microphone == null && mayRecord && !isHeld) microphone = Microphone.open(session)
      val ageUs = microphone?.read()
      if (ageUs == null) {
        // No microphone, or it was taken away. The peer needs the rhythm.
        microphone?.close()
        microphone = null
        if (CallCore.sendSound(call, null, 0) == CallCore.GONE) break
        nextSilence.await()
        continue
      }
      nextSilence.reset()
      val samples = microphone.samples.takeUnless { isMuted || isHeld }
      if (CallCore.sendSound(call, samples, ageUs) == CallCore.GONE) break
    }
    microphone?.close()
  }

  /** Waits 20 ms each time, without drifting. */
  private class Pauses {
    private var next = 0L

    fun reset() {
      next = 0
    }

    fun await() {
      val now = System.nanoTime()
      next = if (next == 0L || now - next > SECOND) now + FRAME_NS else next + FRAME_NS
      val left = next - now
      if (left > 0) Thread.sleep(left / 1_000_000, (left % 1_000_000).toInt())
    }
  }

  private class Microphone(private val record: AudioRecord) {
    val samples = direct()
    private val effects = listOfNotNull(
      if (AcousticEchoCanceler.isAvailable()) AcousticEchoCanceler.create(record.audioSessionId) else null,
      if (NoiseSuppressor.isAvailable()) NoiseSuppressor.create(record.audioSessionId) else null,
    ).onEach { effect: AudioEffect -> effect.enabled = !Timings.isMicrophoneRaw }
    private val recorded = AudioTimestamp()
    private var taken = 0L

    init {
      Timings.note("microphone", effects.joinToString { "${it.javaClass.simpleName} ${it.enabled}" })
    }

    /** Fills [samples]. Returns how long ago the first of them was recorded. */
    fun read(): Long? {
      samples.clear()
      var filled = 0
      while (filled < FRAME_BYTES) {
        samples.position(filled)
        val got = record.read(samples, FRAME_BYTES - filled)
        if (got <= 0) return null
        filled += got
      }
      val first = taken
      taken += CallCore.SOUND_FRAME
      if (record.getTimestamp(recorded, AudioTimestamp.TIMEBASE_MONOTONIC) != AudioRecord.SUCCESS) return FRAME_US
      val at = recorded.nanoTime + (first - recorded.framePosition) * SECOND / CallCore.SOUND_RATE
      val ageUs = (System.nanoTime() - at) / 1000
      Timings.add("sound recorded to read", ageUs / 1000.0)
      return ageUs.takeIf { it in 0..1_000_000 } ?: FRAME_US
    }

    fun close() {
      effects.forEach { it.release() }
      runCatching { record.stop() }
      record.release()
    }

    companion object {
      /** `null` if another app holds the microphone. */
      @SuppressLint("MissingPermission") // The caller knows that it is granted.
      fun open(session: Int): Microphone? {
        val least = AudioRecord.getMinBufferSize(
          CallCore.SOUND_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT
        )
        val source =
          if (Timings.isMicrophoneRaw) MediaRecorder.AudioSource.UNPROCESSED
          else MediaRecorder.AudioSource.VOICE_COMMUNICATION
        val record = try {
          AudioRecord(
            source, CallCore.SOUND_RATE, AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT, maxOf(least, FRAME_BYTES * 4)
          )
        } catch (error: Exception) {
          Log.w(TAG, "no microphone", error)
          return null
        }
        if (record.state == AudioRecord.STATE_INITIALIZED) {
          runCatching { record.startRecording() }
          if (record.recordingState == AudioRecord.RECORDSTATE_RECORDING) return Microphone(record)
        }
        record.release()
        return null
      }
    }
  }

  private companion object {
    const val TAG = "ConnectCall"
    const val SECOND = 1_000_000_000L
    const val FRAME_BYTES = CallCore.SOUND_FRAME * 2
    /** 30 ms. */
    const val FIRST_BUFFER = CallCore.SOUND_FRAME * 3 / 2
    const val FRAME_US = 20_000L
    const val FRAME_NS = 20_000_000L

    fun direct(): ByteBuffer = ByteBuffer.allocateDirect(FRAME_BYTES).order(ByteOrder.nativeOrder())

    fun silence(samples: ByteBuffer) {
      for (index in 0 until FRAME_BYTES step 8) samples.putLong(index, 0)
    }
  }
}
