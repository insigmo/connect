package dev.connect.messenger

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import android.media.audiofx.NoiseSuppressor
import android.os.Process
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread

/** How files of voice messages are called. The same rule is in `voice.rs`. */
internal val VOICE = Regex("voice-\\d{8}-\\d{6}\\.ogg")

/**
 * The microphone for a voice message, 20 ms at a time. `voice/phone.rs` is the other half:
 * it encodes the sound and says when it has enough.
 */
internal object VoiceSound {
  private const val TAG = "ConnectVoice"
  private const val FRAME_BYTES = CallCore.SOUND_FRAME * 2

  /** Sound for the recording [id], or none if there is no microphone. Returns [CallCore.GONE] at its end. */
  @JvmStatic private external fun add(id: Long, samples: ByteBuffer?): Int

  /** Returns at once. The caller knows that the user has allowed it. */
  fun record(context: Context, id: Long) {
    thread(name = "voice-microphone") {
      Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
      val manager = context.getSystemService(AudioManager::class.java)
      // Whatever plays now would be in the recording.
      val quiet = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
        .setAudioAttributes(
          AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
        )
        .build()
      manager.requestAudioFocus(quiet)
      try {
        listen(id)
      } finally {
        manager.abandonAudioFocusRequest(quiet)
      }
    }
  }

  private fun listen(id: Long) {
    val record = open()
    if (record == null) {
      add(id, null)
      return
    }
    val suppressor = if (NoiseSuppressor.isAvailable()) NoiseSuppressor.create(record.audioSessionId) else null
    suppressor?.enabled = true
    val samples = ByteBuffer.allocateDirect(FRAME_BYTES).order(ByteOrder.nativeOrder())
    try {
      while (fill(record, samples)) if (add(id, samples) == CallCore.GONE) return
      // Taken away by another app.
      add(id, null)
    } finally {
      suppressor?.release()
      runCatching { record.stop() }
      record.release()
    }
  }

  private fun fill(record: AudioRecord, samples: ByteBuffer): Boolean {
    var filled = 0
    while (filled < FRAME_BYTES) {
      samples.position(filled)
      val got = record.read(samples, FRAME_BYTES - filled)
      if (got <= 0) return false
      filled += got
    }
    samples.clear()
    return true
  }

  /** `null` if another app holds the microphone. */
  @SuppressLint("MissingPermission")
  private fun open(): AudioRecord? {
    val least = AudioRecord.getMinBufferSize(
      CallCore.SOUND_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT
    )
    val record = try {
      AudioRecord(
        MediaRecorder.AudioSource.MIC, CallCore.SOUND_RATE, AudioFormat.CHANNEL_IN_MONO,
        AudioFormat.ENCODING_PCM_16BIT, maxOf(least, FRAME_BYTES * 10)
      )
    } catch (error: Exception) {
      Log.w(TAG, "no microphone", error)
      return null
    }
    if (record.state == AudioRecord.STATE_INITIALIZED) {
      runCatching { record.startRecording() }
      if (record.recordingState == AudioRecord.RECORDSTATE_RECORDING) return record
    }
    record.release()
    return null
  }
}
