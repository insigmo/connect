package dev.connect.messenger

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper

/**
 * Where the sound of a call goes, and that other apps are quiet during it. Belongs
 * to the thread that draws.
 */
internal class SoundRoutes(
  context: Context,
  wantsSpeaker: Boolean,
  /** Another app took the sound, or gave it back. */
  private val held: (Boolean) -> Unit,
  private val changed: (Route) -> Unit,
) {
  private val audio = context.getSystemService(AudioManager::class.java)
  private val main = Handler(Looper.getMainLooper())
  private var wantsSpeaker = wantsSpeaker
  private var known = emptySet<Route>()
  private var isOpen = false
  private var modeBefore = AudioManager.MODE_NORMAL

  var route = Route.EARPIECE
    private set

  private val devices = object : AudioDeviceCallback() {
    override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = update()

    override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = update()
  }

  private val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
    .setAudioAttributes(
      AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
        .build()
    )
    .setOnAudioFocusChangeListener({ change ->
      when (change) {
        AudioManager.AUDIOFOCUS_GAIN -> held(false)
        // Quieter for a moment is not worth a pause.
        AudioManager.AUDIOFOCUS_LOSS, AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> held(true)
      }
    }, main)
    .build()

  fun open() {
    if (isOpen) return
    isOpen = true
    audio.requestAudioFocus(focus)
    modeBefore = audio.mode
    audio.mode = AudioManager.MODE_IN_COMMUNICATION
    audio.registerAudioDeviceCallback(devices, main)
    update()
  }

  fun close() {
    if (!isOpen) return
    isOpen = false
    audio.unregisterAudioDeviceCallback(devices)
    if (Build.VERSION.SDK_INT >= 31) audio.clearCommunicationDevice() else useOldWay(Route.EARPIECE)
    audio.mode = modeBefore
    audio.abandonAudioFocusRequest(focus)
  }

  fun setSpeaker(on: Boolean) {
    wantsSpeaker = on
    apply()
  }

  private fun update() {
    val now = available()
    // Whoever puts a headset on wants to hear through it.
    val headset = setOf(Route.BLUETOOTH, Route.WIRED)
    if ((now - known).any { it in headset }) wantsSpeaker = false
    known = now
    apply()
  }

  private fun apply() {
    route = chooseRoute(known, wantsSpeaker)
    if (isOpen) {
      if (Build.VERSION.SDK_INT >= 31) {
        val device = audio.availableCommunicationDevices.find { routeOf(it) == route }
        if (device != null) audio.setCommunicationDevice(device) else audio.clearCommunicationDevice()
      } else {
        useOldWay(route)
      }
    }
    changed(route)
  }

  private fun available(): Set<Route> {
    val all = if (Build.VERSION.SDK_INT >= 31) audio.availableCommunicationDevices
    else audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).toList()
    return all.mapNotNull(::routeOf).toSet()
  }

  @Suppress("DEPRECATION") // Before Android 12 there is nothing else.
  private fun useOldWay(route: Route) {
    if (route == Route.BLUETOOTH) audio.startBluetoothSco() else audio.stopBluetoothSco()
    audio.isBluetoothScoOn = route == Route.BLUETOOTH
    audio.isSpeakerphoneOn = route == Route.SPEAKER
  }

  private fun routeOf(device: AudioDeviceInfo): Route? = when (device.type) {
    AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
    AudioDeviceInfo.TYPE_BLE_HEADSET,
    AudioDeviceInfo.TYPE_HEARING_AID -> Route.BLUETOOTH
    AudioDeviceInfo.TYPE_WIRED_HEADSET,
    AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
    AudioDeviceInfo.TYPE_USB_HEADSET -> Route.WIRED
    AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> Route.EARPIECE
    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> Route.SPEAKER
    else -> null
  }
}
