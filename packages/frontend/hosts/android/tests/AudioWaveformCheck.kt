package app.affine.pro.host

import kotlin.math.abs

fun main() {
  val waveform = AudioWaveform()
  repeat(73_001) { frame -> waveform.append(if (frame >= 72_992) -1.0 else 0.0) }
  val decoded = checkNotNull(waveform.result(48_000))
  val duration = 73_001.0 / 48_000
  for (headerUs in listOf(0L, 100_000L, 16_000_000L)) {
    val result = checkNotNull(resolveAudioProbe(decoded, headerUs) {
      error("Decoded frames supply duration without metadata")
    })
    check(result.duration == duration)
    check(result.waveform.size == 1000)
    check(result.waveform.last() == 1f)
    check(result.waveform.dropLast(1).all { it == 0f })
  }

  val short = AudioWaveform()
  short.append(0.25)
  short.append(-0.5)
  short.append(1.0)
  val result = checkNotNull(short.result(48_000))
  check(result.duration == 3.0 / 48_000)
  check(result.waveform.all { it > 0f })
  check(abs(result.waveform[333] - 5f / 12f) < 0.0001f)
  check(result.waveform.first() == 0.25f && result.waveform.last() == 1f)

  val silent = AudioWaveform()
  repeat(17_001) { silent.append(0.0) }
  check(checkNotNull(silent.result(44_100)).waveform.all { it == 0f })
  check(AudioWaveform().result(44_100) == null)
  val fallback = checkNotNull(resolveAudioProbe(null, 900_000L) { 2.75 })
  check(fallback.duration == 2.75 && fallback.waveform.all { it == 0f })
  check(resolveAudioProbe(null, 900_000L) { null }?.duration == 0.9)
  check(resolveAudioProbe(null, 0L) { null } == null)
  println("Audio waveform checks passed")
}
