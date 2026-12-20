package org.burrata.discovery

import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioManager

/**
 * The audio output the sound is routed to and the delay the system reports for it, for the output-delay setting
 * (lyrics and beat views follow the speaker, not the audio buffer). Bluetooth (A2DP, LE audio, hearing aids) is the
 * case that matters: 150-300 ms. Everything here is best effort and never throws.
 */
object OutputRoute {
  /** Android picks Bluetooth over wired over the built-in speaker; `getDevices` does not say which is active. */
  private fun rank(type: Int): Int = when (type) {
    AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLE_SPEAKER,
    AudioDeviceInfo.TYPE_HEARING_AID -> 4
    AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_ACCESSORY -> 3
    AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_LINE_ANALOG,
    AudioDeviceInfo.TYPE_LINE_DIGITAL, AudioDeviceInfo.TYPE_HDMI -> 2
    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> 1
    else -> 0
  }

  private fun kind(type: Int): String = when (rank(type)) {
    4 -> "bluetooth"
    3, 2 -> "wired"
    1 -> "speaker"
    else -> "other"
  }

  /** The hidden `AudioManager.getOutputLatency(streamType)` (milliseconds); reflection is guarded and may be refused. */
  private fun reportedLatencyMs(audio: AudioManager): Int? = try {
    val value = AudioManager::class.java.getMethod("getOutputLatency", Int::class.javaPrimitiveType)
      .invoke(audio, AudioManager.STREAM_MUSIC) as? Int
    value?.takeIf { it in 1..3000 }
  } catch (_: Throwable) { null }

  /** Two buffers of the device's native size: the floor of any output path. */
  private fun bufferMs(audio: AudioManager): Int {
    val frames = audio.getProperty(AudioManager.PROPERTY_OUTPUT_FRAMES_PER_BUFFER)?.toIntOrNull() ?: return 0
    val rate = audio.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE)?.toIntOrNull() ?: return 0
    return if (rate > 0) frames * 2 * 1000 / rate else 0
  }

  /** JSON `{"key","label","kind","latencyMs"}` or "" when no output is known. */
  fun describe(context: Context): String {
    val audio = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    val device = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).maxByOrNull { rank(it.type) } ?: return ""
    val name = device.productName?.toString().orEmpty()
    val kind = kind(device.type)
    var latency = reportedLatencyMs(audio) ?: bufferMs(audio)
    // The framework often reports only the local buffer for Bluetooth; the radio link adds at least this much.
    if (kind == "bluetooth" && latency < 120) latency += 180
    val label = when {
      name.isNotEmpty() && kind != "speaker" -> name
      kind == "speaker" -> "Phone speaker"
      else -> "Audio output"
    }
    return org.json.JSONObject()
      .put("key", "android:${device.type}:$name")
      .put("label", label)
      .put("kind", kind)
      .put("latencyMs", latency)
      .toString()
  }
}
