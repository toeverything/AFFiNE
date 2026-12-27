package app.affine.pro.host

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.media.PlaybackParams
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.concurrent.Executors

private const val TAG = "AffineAudio"
private const val PROGRESS_MS = 125L

internal class AudioPlaybackBridge(
  private val context: Context,
  private val handle: Long,
  private val scheduleFrame: () -> Unit,
) {
  private data class Token(val scope: Long, val resource: Long, val play: Long)

  private class ProbeJob(val token: Token) {
    @Volatile var cancelled = false
  }

  private class Player(val token: Token, val media: MediaPlayer, var position: Long, var rate: Float) {
    var duration = 0L
    var prepared = false
    var started = false
    var seeking = false
    var nextSeek: Long? = null
    var abandonFocus: (() -> Unit)? = null
  }

  private val handler = Handler(Looper.getMainLooper())
  private val executor = Executors.newSingleThreadExecutor { task -> Thread(task, "AffineAudioProbe") }
  private val fields = LongArray(6)
  private val manager = context.getSystemService(AudioManager::class.java)
  private val attributes = AudioAttributes.Builder()
    .setUsage(AudioAttributes.USAGE_MEDIA)
    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
    .build()
  private var current: Player? = null
  private var probing: ProbeJob? = null
  private var closed = false
  private var noisyRegistered = false
  private val noisy = object : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
      if (intent.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) pauseActiveForLifecycle()
    }
  }
  private val progress = object : Runnable {
    override fun run() {
      val player = current ?: return
      if (!player.started) return
      runPlayer(player) {
        report(player, PROGRESS, position(player))
        handler.postDelayed(this, PROGRESS_MS)
      }
    }
  }

  fun drainPendingCommands() {
    if (closed || !NativeBridge.nativeAudioHasPendingCommands(handle, probing == null)) return
    while (NativeBridge.nativeAudioNextCommand(handle, probing == null, fields)) {
      val token = Token(fields[1], fields[2], fields[3])
      when (fields[0].toInt()) {
        PROBE -> probe(token)
        PLAY -> play(token, fields[4], Float.fromBits(fields[5].toInt()))
        PAUSE -> current?.takeIf { it.token == token }?.let {
          val position = position(it)
          releasePlayer()
          report(it, PAUSED, position)
        }
        STOP -> if (current?.token == token) releasePlayer()
        SEEK -> current?.takeIf { it.token == token }?.let {
          runPlayer(it) { seek(it, fields[4]) }
        }
        SET_RATE -> current?.takeIf { it.token == token }?.let {
          it.rate = Float.fromBits(fields[5].toInt())
          if (it.started) runPlayer(it) {
            applyRate(it)
            report(it, PLAYING, position(it))
          }
        }
        INVALIDATE -> discard { it.scope == token.scope && it.resource == token.resource }
        RELEASE_SCOPE -> discard { it.scope == token.scope }
      }
    }
  }

  fun pauseActiveForLifecycle() {
    if (closed) return
    val player = current
    val position = player?.let(::position) ?: 0L
    releasePlayer()
    val token = player?.token
    if (NativeBridge.nativeAudioPauseForLifecycle(
        handle, token?.scope ?: 0L, token?.resource ?: 0L, token?.play ?: 0L, position,
      )
    ) scheduleFrame()
  }

  fun close() {
    if (closed) return
    pauseActiveForLifecycle()
    closed = true
    probing?.cancelled = true
    probing?.let { NativeBridge.nativeAudioDeliverProbeFailed(handle, it.token.scope, it.token.resource) }
    probing = null
    executor.shutdownNow()
  }

  private fun discard(matches: (Token) -> Boolean) {
    if (current?.token?.let(matches) == true) releasePlayer()
    probing?.takeIf { matches(it.token) }?.cancelled = true
  }

  private fun probe(token: Token) {
    val job = ProbeJob(token)
    probing = job
    executor.execute {
      val result = try {
        if (job.cancelled) null else inspectAudio({ AudioBytes(token) }) { job.cancelled }
      } catch (e: Exception) {
        if (!job.cancelled) Log.w(TAG, "Cannot inspect audio", e)
        null
      }
      handler.post {
        if (closed) return@post
        probing = null
        if (!job.cancelled) {
          val ready = result != null && NativeBridge.nativeAudioDeliverProbeReady(
            handle, token.scope, token.resource, result.duration, result.waveform,
          )
          val changed = ready || NativeBridge.nativeAudioDeliverProbeFailed(handle, token.scope, token.resource)
          if (changed) scheduleFrame()
        }
        drainPendingCommands()
      }
    }
  }

  private fun play(token: Token, position: Long, rate: Float) {
    releasePlayer()
    val media = try {
      MediaPlayer()
    } catch (e: RuntimeException) {
      Log.w(TAG, "Cannot create audio player", e)
      if (NativeBridge.nativeAudioPlaybackState(
          handle, token.scope, token.resource, token.play, UNAVAILABLE, position, 0, rate,
        )
      ) scheduleFrame()
      return
    }
    val player = Player(token, media, position, rate)
    current = player
    runPlayer(player) {
      media.setAudioAttributes(attributes)
      media.setOnPreparedListener {
        runPlayer(player) {
          player.prepared = true
          player.duration = media.duration.toLong().coerceAtLeast(0L)
          if (player.position > 0L) seek(player, player.position) else start(player)
        }
      }
      media.setOnSeekCompleteListener {
        runPlayer(player) {
          player.seeking = false
          val pending = player.nextSeek
          player.nextSeek = null
          if (pending != null) seek(player, pending)
          else if (!player.started) start(player)
          else report(player, PLAYING, position(player))
        }
      }
      media.setOnCompletionListener {
        if (current === player) {
          releasePlayer()
          report(player, ENDED, player.duration)
        }
      }
      media.setOnErrorListener { _, what, extra ->
        if (current === player) {
          Log.w(TAG, "Audio player error ${what}/${extra}")
          finishFailed(player, FAILED)
        }
        true
      }
      registerNoisyReceiver()
      media.setDataSource(AudioBytes(token))
      media.prepareAsync()
    }
  }

  private fun start(player: Player) {
    val audioManager = manager
    val abandon = audioManager?.let { requestFocus(it, player) }
    if (abandon == null) {
      finishFailed(player, UNAVAILABLE)
      return
    }
    player.abandonFocus = abandon
    player.media.start()
    player.started = true
    if (player.rate != 1f) applyRate(player)
    report(player, PLAYING, position(player))
    handler.postDelayed(progress, PROGRESS_MS)
  }

  private fun registerNoisyReceiver() {
    val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
    if (Build.VERSION.SDK_INT >= 33) {
      context.registerReceiver(noisy, filter, Context.RECEIVER_NOT_EXPORTED)
    } else {
      context.registerReceiver(noisy, filter)
    }
    noisyRegistered = true
  }

  @Suppress("DEPRECATION")
  private fun requestFocus(manager: AudioManager, player: Player): (() -> Unit)? {
    val listener = AudioManager.OnAudioFocusChangeListener { change ->
      if (current === player && (change == AudioManager.AUDIOFOCUS_LOSS ||
          change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT ||
          change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK)
      ) pauseActiveForLifecycle()
    }
    if (Build.VERSION.SDK_INT >= 26) {
      val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(attributes)
        .setWillPauseWhenDucked(true)
        .setOnAudioFocusChangeListener(listener, handler)
        .build()
      if (manager.requestAudioFocus(request) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) return null
      return { manager.abandonAudioFocusRequest(request) }
    }
    if (manager.requestAudioFocus(listener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN)
      != AudioManager.AUDIOFOCUS_REQUEST_GRANTED
    ) return null
    return { manager.abandonAudioFocus(listener) }
  }

  @Suppress("DEPRECATION")
  private fun seek(player: Player, position: Long) {
    val bounded = position.coerceIn(0L, player.duration.takeIf { it > 0 } ?: Int.MAX_VALUE.toLong())
    player.position = bounded
    if (!player.prepared) return
    if (player.seeking) {
      player.nextSeek = bounded
    } else {
      player.seeking = true
      if (Build.VERSION.SDK_INT >= 26) player.media.seekTo(bounded, MediaPlayer.SEEK_CLOSEST)
      else player.media.seekTo(bounded.toInt())
    }
  }

  private fun applyRate(player: Player) {
    try {
      player.media.playbackParams = PlaybackParams().setSpeed(player.rate.coerceIn(0.5f, 3f)).setPitch(1f)
    } catch (e: IllegalArgumentException) {
      Log.w(TAG, "Audio rate unavailable", e)
      player.rate = actualRate(player)
    } catch (e: IllegalStateException) {
      Log.w(TAG, "Cannot change audio rate", e)
      player.rate = actualRate(player)
    }
  }

  private fun actualRate(player: Player): Float =
    try { player.media.playbackParams.speed } catch (_: RuntimeException) { 1f }

  private fun position(player: Player): Long {
    if (!player.prepared || player.seeking) return player.position
    return try {
      player.media.currentPosition.toLong().coerceAtLeast(0L).also { player.position = it }
    } catch (_: IllegalStateException) {
      player.position
    }
  }

  private inline fun runPlayer(player: Player, operation: () -> Unit) {
    if (current !== player) return
    try {
      operation()
    } catch (e: Exception) {
      Log.w(TAG, "Audio player operation failed", e)
      finishFailed(player, FAILED)
    }
  }

  private fun finishFailed(player: Player, event: Int) {
    val position = position(player)
    releasePlayer()
    report(player, event, position)
  }

  private fun report(player: Player, event: Int, position: Long) {
    val token = player.token
    if (NativeBridge.nativeAudioPlaybackState(
        handle, token.scope, token.resource, token.play, event, position, player.duration, player.rate,
      )
    ) scheduleFrame()
  }

  private fun releasePlayer() {
    val player = current
    current = null
    handler.removeCallbacks(progress)
    try {
      if (player?.started == true) player.media.pause()
    } catch (e: IllegalStateException) {
      Log.w(TAG, "Cannot pause audio player", e)
    } finally {
      try {
        player?.media?.release()
      } finally {
        player?.abandonFocus?.invoke()
        if (noisyRegistered) {
          noisyRegistered = false
          context.unregisterReceiver(noisy)
        }
      }
    }
  }

  private inner class AudioBytes(private val token: Token) : MediaDataSource() {
    @Volatile private var closed = false

    override fun getSize(): Long = if (closed) -1L else NativeBridge.nativeAudioResourceSize(
      handle, token.scope, token.resource, token.play,
    )

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int =
      if (closed) -1 else NativeBridge.nativeAudioReadAt(
        handle, token.scope, token.resource, token.play, position, buffer, offset, size,
      )

    override fun close() {
      closed = true
    }
  }

  private companion object {
    const val PROBE = 1
    const val PLAY = 2
    const val PAUSE = 3
    const val STOP = 4
    const val SEEK = 5
    const val SET_RATE = 6
    const val INVALIDATE = 7
    const val RELEASE_SCOPE = 8
    const val PLAYING = 1
    const val PAUSED = 2
    const val ENDED = 3
    const val FAILED = 4
    const val UNAVAILABLE = 5
    const val PROGRESS = 6
  }
}
