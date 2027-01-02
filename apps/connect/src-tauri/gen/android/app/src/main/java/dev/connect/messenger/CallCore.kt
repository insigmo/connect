package dev.connect.messenger

import java.nio.ByteBuffer

/**
 * The Rust side of a call. The other half is `calls/bridge.rs`, and the numbers
 * mean the same there.
 *
 * Every function gets the number of the call and returns [GONE] if there is no such
 * call any more. Buffers have to be direct ones, because sound and
 * pictures are read and written in place. The functions that start with `next`
 * wait for a moment and need a thread of their own.
 */
internal object CallCore {
  const val GONE = -1
  const val NOTHING = 0

  /** Kinds of events. */
  const val VIEW = 1
  const val CONNECTED = 2
  const val ENCODER = 3
  const val KEYFRAME = 4
  const val PEER_VIDEO = 5

  /** What the user pressed. */
  const val ANSWER = 1
  const val ANSWER_WITH_VIDEO = 2
  const val HANG_UP = 3
  const val MUTE = 4
  const val UNMUTE = 5
  const val CAMERA_ON = 6
  const val CAMERA_OFF = 7
  const val RECORD = 8
  const val STOP_RECORD = 9

  /** Paths. */
  const val DIRECT = 1L
  const val SERVER = 2L

  /** Samples in the 20 ms of sound that are sent and played at a time. */
  const val SOUND_FRAME = 960
  const val SOUND_RATE = 48_000

  @JvmStatic external fun nextEvent(id: Long, details: LongArray): Int
  @JvmStatic external fun act(id: Long, action: Int): Int
  @JvmStatic external fun sendSound(id: Long, samples: ByteBuffer?, ageUs: Long): Int
  @JvmStatic external fun playSound(id: Long, samples: ByteBuffer): Int
  @JvmStatic external fun setOutputDelay(id: Long, delayUs: Long): Int
  @JvmStatic external fun videoReady(id: Long): Int
  @JvmStatic external fun sendPicture(id: Long, frame: ByteBuffer, len: Int, keyframe: Boolean, ageUs: Long): Int
  @JvmStatic external fun nextPicture(id: Long, details: LongArray): Int
  /** Without a buffer the picture is dropped. */
  @JvmStatic external fun takePicture(id: Long, into: ByteBuffer?): Int
  @JvmStatic external fun pictureLost(id: Long): Int
  @JvmStatic external fun stats(id: Long, details: LongArray): Int
}

/** How far a call is, and in the end why it is over. */
internal enum class Stage(val number: Long, val text: Int) {
  CALLING(0, R.string.call_calling),
  RINGING(1, R.string.call_ringing),
  INCOMING(2, R.string.call_incoming),
  ACTIVE(3, R.string.call_connecting),
  HUNG_UP(10, R.string.call_over),
  HUNG_UP_BY_PEER(11, R.string.call_over_by_peer),
  DECLINED(12, R.string.call_declined),
  DECLINED_BY_PEER(13, R.string.call_declined_by_peer),
  BUSY(14, R.string.call_busy),
  CANCELLED(15, R.string.call_cancelled),
  MISSED(16, R.string.call_missed),
  NO_ANSWER(17, R.string.call_no_answer),
  UNREACHABLE(18, R.string.call_unreachable),
  UNSUPPORTED(19, R.string.call_unsupported),
  LOST(20, R.string.call_lost),
  FAILED(21, R.string.call_failed);

  val isOver get() = number >= 10

  /** The user ended it and needs no explanation. */
  val isOwnEnd get() = this == HUNG_UP || this == DECLINED || this == CANCELLED

  companion object {
    fun of(number: Long) = entries.find { it.number == number } ?: HUNG_UP
  }
}
