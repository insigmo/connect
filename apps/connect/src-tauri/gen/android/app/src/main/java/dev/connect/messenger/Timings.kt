package dev.connect.messenger

/** Measured times of a call, for tests with a development build. Does nothing in a release. */
internal object Timings {
  private const val MOST = 20_000
  private val values = mutableMapOf<String, MutableList<Double>>()
  private val notes = mutableMapOf<String, String>()

  /** A test wants to hear the loudspeaker, which echo cancellation would remove. */
  @Volatile var isMicrophoneRaw = false

  @Synchronized
  fun add(name: String, value: Double) {
    if (!BuildConfig.DEBUG) return
    val list = values.getOrPut(name) { mutableListOf() }
    if (list.size < MOST) list += value
  }

  @Synchronized
  fun note(name: String, value: String) {
    if (BuildConfig.DEBUG) notes[name] = value
  }

  /** Median, 95% and number of the values since the last call of this function. */
  @Synchronized
  fun take(): Map<String, String> {
    val summary = values.filterValues { it.isNotEmpty() }.mapValues { (_, list) ->
      list.sort()
      val at = { share: Double -> "%.1f".format(java.util.Locale.ROOT, list[((list.size - 1) * share).toInt()]) }
      "${at(0.5)} / ${at(0.95)} (${list.size})"
    }
    values.clear()
    return summary + notes
  }
}
