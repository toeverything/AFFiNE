package app.affine.pro.host

import android.os.Handler
import android.os.Looper

/**
 * Leading + trailing 100 ms throttle for `TYPE_WINDOW_CONTENT_CHANGED` subtree
 * announcements so 60-120 fps scroll and animation frames keep the virtual view
 * cache up to date without flooding TalkBack.
 */
internal class ShellAccessibilityContentThrottle(
  private val windowNanos: Long = DEFAULT_WINDOW_NANOS,
  private val clockNanos: () -> Long = System::nanoTime,
  private val scheduleTrailing: (delayMs: Long, task: Runnable) -> Unit = DEFAULT_SCHEDULE,
  private val cancelTrailing: (task: Runnable) -> Unit = DEFAULT_CANCEL,
  private val emitContentChanged: () -> Unit,
) {
  private var hasSent = false
  private var lastSentNanos = 0L
  private var pending = false
  private val trailingRunnable = Runnable { flushTrailing() }

  /**
   * Record whether the latest frame published a new accessibility tree, emitting
   * immediately on the leading edge (>= `windowNanos` since the previous emit) or
   * deferring to a single deduplicated trailing flush.
   */
  fun onSync(treeChanged: Boolean) {
    if (!pending && !treeChanged) return

    val nowNanos = clockNanos()
    if (!hasSent || nowNanos - lastSentNanos >= windowNanos) {
      emitNow(nowNanos)
    } else if (!pending) {
      scheduleTrailingForRemaining(nowNanos)
    }
  }

  /** Cancel any pending trailing flush and clear unsent pending state. */
  fun cancel() {
    if (pending) {
      pending = false
      cancelTrailing(trailingRunnable)
    }
  }

  private fun flushTrailing() {
    if (!pending) return
    pending = false
    val nowNanos = clockNanos()
    if (hasSent && nowNanos - lastSentNanos < windowNanos) {
      scheduleTrailingForRemaining(nowNanos)
      return
    }
    emitNow(nowNanos)
  }

  private fun scheduleTrailingForRemaining(nowNanos: Long) {
    val remainingNanos = (windowNanos - (nowNanos - lastSentNanos)).coerceAtLeast(1L)
    val delayMs = ((remainingNanos + NANOS_PER_MS - 1L) / NANOS_PER_MS).coerceAtLeast(1L)
    pending = true
    scheduleTrailing(delayMs, trailingRunnable)
  }

  private fun emitNow(nowNanos: Long) {
    if (pending) {
      pending = false
      cancelTrailing(trailingRunnable)
    }
    hasSent = true
    lastSentNanos = nowNanos
    emitContentChanged()
  }

  companion object {
    const val DEFAULT_WINDOW_NANOS = 100_000_000L
    private const val NANOS_PER_MS = 1_000_000L
    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
    private val DEFAULT_SCHEDULE: (Long, Runnable) -> Unit = { delayMs, task ->
      mainHandler.postDelayed(task, delayMs)
    }
    private val DEFAULT_CANCEL: (Runnable) -> Unit = { task ->
      mainHandler.removeCallbacks(task)
    }
  }
}
