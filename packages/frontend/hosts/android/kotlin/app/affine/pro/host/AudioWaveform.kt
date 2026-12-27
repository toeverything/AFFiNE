package app.affine.pro.host

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaDataSource
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.os.SystemClock
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs

private const val TAG = "AffineAudio"
private const val FINE_BUCKETS = 8192
private const val BUCKETS = 1000
private const val CODEC_WAIT_US = 10_000L
private const val CODEC_STALL_MS = 3_000L

internal data class AudioProbe(val duration: Double, val waveform: FloatArray)

internal fun inspectAudio(source: () -> MediaDataSource, cancelled: () -> Boolean): AudioProbe? {
  var headerDurationUs = 0L
  var decoded: AudioProbe? = null
  val extractor = MediaExtractor()
  try {
    source().use { data ->
      extractor.setDataSource(data)
      for (index in 0 until extractor.trackCount) {
        if (cancelled()) return null
        val format = extractor.getTrackFormat(index)
        val mime = format.getString(MediaFormat.KEY_MIME) ?: continue
        if (!mime.startsWith("audio/")) continue
        if (format.containsKey(MediaFormat.KEY_DURATION)) {
          headerDurationUs = format.getLong(MediaFormat.KEY_DURATION)
        }
        extractor.selectTrack(index)
        decoded = decodeWaveform(extractor, format, mime, cancelled)
        break
      }
    }
  } catch (e: Exception) {
    if (!cancelled()) Log.w(TAG, "Cannot decode audio waveform", e)
  } finally {
    extractor.release()
  }
  if (cancelled()) return null
  return resolveAudioProbe(decoded, headerDurationUs) { metadataDuration(source) }
}

internal fun resolveAudioProbe(
  decoded: AudioProbe?, headerDurationUs: Long, readMetadataDuration: () -> Double?,
): AudioProbe? {
  if (decoded != null) return decoded
  val fallback = readMetadataDuration() ?: (headerDurationUs / 1_000_000.0).takeIf { it > 0 }
  return fallback?.let { AudioProbe(it, FloatArray(BUCKETS)) }
}

private fun metadataDuration(source: () -> MediaDataSource): Double? {
  val retriever = MediaMetadataRetriever()
  try {
    return source().use { data ->
      retriever.setDataSource(data)
      val millis = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull()
      millis?.takeIf { it > 0L }?.let { it / 1000.0 }
    }
  } catch (e: Exception) {
    Log.w(TAG, "Cannot read audio duration", e)
    return null
  } finally {
    retriever.release()
  }
}

private fun decodeWaveform(
  extractor: MediaExtractor,
  format: MediaFormat,
  mime: String,
  cancelled: () -> Boolean,
): AudioProbe? {
  val codec = MediaCodec.createDecoderByType(mime)
  try {
    codec.configure(format, null, null, 0)
    codec.start()
    val info = MediaCodec.BufferInfo()
    var pcm: PcmWaveform? = null
    var inputDone = false
    var lastProgress = SystemClock.elapsedRealtime()
    while (!cancelled() && !Thread.currentThread().isInterrupted) {
      if (!inputDone) {
        val input = codec.dequeueInputBuffer(CODEC_WAIT_US)
        if (input >= 0) {
          val buffer = checkNotNull(codec.getInputBuffer(input))
          buffer.clear()
          val size = extractor.readSampleData(buffer, 0)
          if (size < 0) {
            codec.queueInputBuffer(input, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            inputDone = true
          } else {
            codec.queueInputBuffer(input, 0, size, extractor.sampleTime, 0)
            extractor.advance()
          }
          lastProgress = SystemClock.elapsedRealtime()
        }
      }
      when (val output = codec.dequeueOutputBuffer(info, CODEC_WAIT_US)) {
        MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
          check(pcm?.hasSamples != true)
          pcm = PcmWaveform(codec.outputFormat)
          lastProgress = SystemClock.elapsedRealtime()
        }
        MediaCodec.INFO_TRY_AGAIN_LATER -> {
          check(SystemClock.elapsedRealtime() - lastProgress < CODEC_STALL_MS)
        }
        else -> if (output >= 0) {
          val ended = (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0
          try {
            if (info.size > 0 && (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) {
              val waveform = pcm ?: PcmWaveform(codec.outputFormat).also { pcm = it }
              val buffer = checkNotNull(codec.getOutputBuffer(output)).order(ByteOrder.nativeOrder())
              waveform.append(buffer, info.offset, info.size)
            }
          } finally {
            codec.releaseOutputBuffer(output, false)
          }
          if (ended) return pcm?.result()
          lastProgress = SystemClock.elapsedRealtime()
        }
      }
    }
    return null
  } finally {
    codec.release()
  }
}

private class PcmWaveform(format: MediaFormat) {
  private val encoding = if (format.containsKey(MediaFormat.KEY_PCM_ENCODING)) {
    format.getInteger(MediaFormat.KEY_PCM_ENCODING)
  } else {
    AudioFormat.ENCODING_PCM_16BIT
  }
  private val bytesPerSample = when (encoding) {
    AudioFormat.ENCODING_PCM_8BIT -> 1
    AudioFormat.ENCODING_PCM_16BIT -> 2
    AudioFormat.ENCODING_PCM_24BIT_PACKED -> 3
    AudioFormat.ENCODING_PCM_FLOAT, AudioFormat.ENCODING_PCM_32BIT -> 4
    else -> error("Unsupported PCM format")
  }
  private val channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
  private val sampleRate = format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
  private val stride = bytesPerSample * channels
  private val waveform = AudioWaveform()
  val hasSamples get() = waveform.frameCount != 0L

  init {
    require(channels in 1..32 && sampleRate in 1..768_000)
  }

  fun append(buffer: ByteBuffer, offset: Int, size: Int) {
    val end = offset + size
    var cursor = offset
    while (cursor <= end - stride) {
      val sample = when (encoding) {
        AudioFormat.ENCODING_PCM_8BIT -> ((buffer.get(cursor).toInt() and 0xff) - 128) / 128.0
        AudioFormat.ENCODING_PCM_16BIT -> buffer.getShort(cursor) / 32768.0
        AudioFormat.ENCODING_PCM_24BIT_PACKED -> {
          val value = (buffer.get(cursor).toInt() and 0xff) or
            ((buffer.get(cursor + 1).toInt() and 0xff) shl 8) or (buffer.get(cursor + 2).toInt() shl 16)
          value / 8388608.0
        }
        AudioFormat.ENCODING_PCM_FLOAT -> buffer.getFloat(cursor).toDouble()
        else -> buffer.getInt(cursor) / 2147483648.0
      }
      waveform.append(sample)
      cursor += stride
    }
  }

  fun result(): AudioProbe? = waveform.result(sampleRate)
}

internal class AudioWaveform {
  private val sums = DoubleArray(FINE_BUCKETS)
  private val counts = LongArray(FINE_BUCKETS)
  private var used = 0
  private var bucketWidth = 1L
  var frameCount = 0L
    private set

  fun append(sample: Double) {
    if (used == 0 || counts[used - 1] == bucketWidth) {
      if (used == FINE_BUCKETS) mergePairs()
      sums[used] = 0.0
      counts[used] = 0
      used += 1
    }
    val bucket = used - 1
    if (sample.isFinite()) sums[bucket] += abs(sample)
    counts[bucket] += 1
    frameCount += 1
  }

  private fun mergePairs() {
    used /= 2
    for (i in 0 until used) {
      sums[i] = sums[2 * i] + sums[2 * i + 1]
      counts[i] = counts[2 * i] + counts[2 * i + 1]
    }
    bucketWidth *= 2
  }

  fun result(sampleRate: Int): AudioProbe? {
    if (frameCount == 0L || sampleRate <= 0) return null
    var fine = 0
    var fineEnd = counts[0].toDouble()
    var start = 0.0
    val waveform = FloatArray(BUCKETS) { index ->
      val end = frameCount.toDouble() * (index + 1) / BUCKETS
      var sum = 0.0
      var cursor = start
      while (cursor < end && fine < used) {
        val overlapEnd = minOf(fineEnd, end)
        sum += (sums[fine] / counts[fine]) * (overlapEnd - cursor)
        cursor = overlapEnd
        if (cursor == fineEnd) {
          fine += 1
          if (fine < used) fineEnd += counts[fine]
        }
      }
      val avg = sum / (end - start)
      start = end
      avg.toFloat()
    }
    val max = waveform.max()
    if (max > 0f) for (i in waveform.indices) waveform[i] /= max
    return AudioProbe(frameCount.toDouble() / sampleRate, waveform)
  }
}
