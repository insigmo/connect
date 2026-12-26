package dev.connect.messenger

import java.nio.ByteBuffer

/**
 * The Rust side of a call. The other half is `calls/bridge.rs`, and the numbers
 * mean the same there.
 *
 * Every function gets the number of the call and returns [GONE] if that is no
 * longer the one on the screen. Buffers have to be direct ones, because sound and
 * pictures are read and written in place. The functions that start with `next`
 * wait for a moment and need a thread of their own.
 */
internal object CallCore {
  const val GONE = -1
  const val NOTHING = 0

  /** Kinds of events. */
  const val STAGE = 1
  const val CONNECTED = 2
  const val ENCODER = 3
  const val KEYFRAME = 4
  const val PEER_VIDEO = 5

  /** What the user pressed. */
  const val ANSWER = 1
  const val HANG_UP = 2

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
  @JvmStatic external fun setVideoOn(id: Long, on: Boolean): Int
  @JvmStatic external fun videoReady(id: Long): Int
  @JvmStatic external fun sendPicture(id: Long, frame: ByteBuffer, len: Int, keyframe: Boolean, ageUs: Long): Int
  @JvmStatic external fun nextPicture(id: Long, details: LongArray): Int
  /** Without a buffer the picture is dropped. */
  @JvmStatic external fun takePicture(id: Long, into: ByteBuffer?): Int
  @JvmStatic external fun pictureLost(id: Long): Int
  @JvmStatic external fun stats(id: Long, details: LongArray): Int
}

/** How far a call is. */
internal enum class Stage(val number: Long) {
  CALLING(0),
  RINGING(1),
  INCOMING(2),
  ACTIVE(3),
  HUNG_UP(10),
  DECLINED(11),
  BUSY(12),
  NO_ANSWER(13),
  UNREACHABLE(14),
  LOST(15);

  val isOver get() = number >= 10

  companion object {
    fun of(number: Long) = entries.find { it.number == number } ?: HUNG_UP
  }
}
