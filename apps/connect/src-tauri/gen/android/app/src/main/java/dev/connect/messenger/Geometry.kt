package dev.connect.messenger

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Width and height of a picture as people see it. */
internal data class PictureSize(val width: Int, val height: Int) {
  val isTall get() = height > width
}

/**
 * The size of a picture with the given number of lines, 16 to 9. The lines are
 * counted on the shorter side, however the phone is held.
 */
internal fun pictureSize(lines: Int, isTall: Boolean): PictureSize {
  val long = lines * 16 / 9 / 2 * 2
  return if (isTall) PictureSize(lines, long) else PictureSize(long, lines)
}

/**
 * How the phone is held, in quarter turns clockwise as degrees. `angle` is the
 * exact one. Between two positions the last one stays, so that the picture does
 * not flip back and forth.
 */
internal fun heldAngle(angle: Int, last: Int): Int {
  val apart = abs(angle - last).let { min(it, 360 - it) }
  return if (apart < 60) last else (angle + 45) / 90 * 90 % 360
}

/**
 * By how many degrees, against the clock, the picture of a camera has to be
 * turned to be upright for others. It is given as the user sees it on a phone
 * that is held upright, but not mirrored.
 */
internal fun turnFor(held: Int, isFront: Boolean): Int = if (isFront) held else (360 - held) % 360

/** Factors that enlarge a picture so that it covers another shape without being distorted. */
internal fun cover(picture: Float, shape: Float): Pair<Float, Float> =
  if (picture > shape) Pair(picture / shape, 1f) else Pair(1f, shape / picture)

/**
 * The size at which a picture is shown in a view. It covers the view if that cuts
 * off little. A wide picture on a tall screen is shown whole.
 */
internal fun shownSize(picture: PictureSize, width: Int, height: Int): PictureSize {
  if (picture.width <= 0 || picture.height <= 0) return PictureSize(width, height)
  val across = width.toFloat() / picture.width
  val down = height.toFloat() / picture.height
  val covering = max(across, down)
  val fitting = min(across, down)
  val scale = if (covering <= fitting * MOST_CROP) covering else fitting
  return PictureSize((picture.width * scale).roundToInt(), (picture.height * scale).roundToInt())
}

private const val MOST_CROP = 1.5f

/** Leaves out pictures of the camera so that the wanted number per second remains. */
internal class Pacer {
  private var next = Long.MIN_VALUE

  fun isDue(timeNs: Long, perSecond: Int): Boolean {
    val interval = 1_000_000_000L / max(perSecond, 1)
    // The camera is never exactly on time.
    if (next != Long.MIN_VALUE && timeNs < next - interval / 4) return false
    next = if (next == Long.MIN_VALUE || timeNs - next > interval) timeNs + interval else next + interval
    return true
  }
}

/** Ways for the sound, the preferred ones first. */
internal enum class Route { BLUETOOTH, WIRED, EARPIECE, SPEAKER }

/**
 * Where the sound of a call goes. The loudspeaker is what the user asked for. A
 * headset is better than the earpiece, and a device without an earpiece uses the
 * loudspeaker.
 */
internal fun chooseRoute(available: Set<Route>, wantsSpeaker: Boolean): Route =
  if (wantsSpeaker) Route.SPEAKER
  else Route.entries.firstOrNull { it in available } ?: Route.SPEAKER
