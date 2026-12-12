package app.affine.pro.host

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import java.io.File
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * Dedicated zero-UI share-sheet trampoline (`@android:style/Theme.Translucent.NoTitleBar`,
 * `excludeFromRecents="true"`, `noHistory="true"`, `taskAffinity=""`).
 *
 * Keeps the temporary `ClipData` / `FLAG_GRANT_READ_URI_PERMISSION` grant alive while copying
 * bounded (`<= 64 MiB`) `content://` stream bytes into `<filesDir>/share-inbox/`, surfaces a
 * visible `Toast` when an incoming share fails completely or partially, routes into the
 * single `MainActivity` task (`singleTask`), and finishes once all queued intents complete
 * so Recents never retains or replays a duplicate AFFiNE task.
 */
class ShareReceiverActivity : Activity() {
  companion object {
    private val sharedWorkerExecutor: ExecutorService =
      Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "affine-share-receiver").apply { isDaemon = true }
      }

    /** Capture each destination before an earlier attachment can delay this batch. */
    internal fun enqueueShare(
      filesDir: File,
      executor: java.util.concurrent.Executor,
      persist: (String) -> Unit,
    ): Boolean {
      val scope = runCatching {
        AuthSessionStore(filesDir.absolutePath).getOrCreateInstallationId()
        NativeBridge.nativeIncomingShareScope(filesDir.absolutePath)
      }.getOrNull() ?: return false
      executor.execute { persist(scope) }
      return true
    }

    fun toastMessageForFailure(
      reason: ShareDiskInbox.ShareRejectReason,
      hasPendingManifests: Boolean = true,
    ): String = when (reason) {
      ShareDiskInbox.ShareRejectReason.QUOTA_EXCEEDED ->
        if (hasPendingManifests) {
          "AFFiNE share inbox is full. This share was not saved."
        } else {
          "AFFiNE share inbox is temporarily full; please try again"
        }
      ShareDiskInbox.ShareRejectReason.OVERSIZE_ITEM ->
        "Shared item exceeds the 64 MB attachment limit"
      ShareDiskInbox.ShareRejectReason.BATCH_LIMIT_EXCEEDED ->
        "Shared items exceed the 256-item batch limit"
      ShareDiskInbox.ShareRejectReason.STREAM_UNREADABLE ->
        "Unable to read shared content"
      ShareDiskInbox.ShareRejectReason.STORAGE_UNAVAILABLE ->
        "Unable to save shared content to local storage"
      ShareDiskInbox.ShareRejectReason.UNSUPPORTED_PAYLOAD,
      ShareDiskInbox.ShareRejectReason.NONE,
      -> "Unsupported shared content format"
    }
  }

  private val mainHandler = Handler(Looper.getMainLooper())
  private var inFlightTasks = 0

  @Suppress("DEPRECATION")
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    overridePendingTransition(0, 0)
    if (savedInstanceState != null) {
      finishSilently()
      return
    }
    handleShareIntent(intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    handleShareIntent(intent)
  }

  private fun handleShareIntent(incoming: Intent?) {
    if (
      incoming == null ||
      ShareIntentBridge.isHistoryLaunch(incoming.flags) ||
      !ShareIntentBridge.isShareActionIntent(incoming)
    ) {
      if (inFlightTasks == 0) {
        finishSilently()
      }
      return
    }

    val action = incoming.action ?: run {
      if (inFlightTasks == 0) {
        finishSilently()
      }
      return
    }
    val mimeType = incoming.type ?: "text/plain"
    val subject = incoming.getStringExtra(Intent.EXTRA_SUBJECT) ?: ""
    val text = incoming.getStringExtra(Intent.EXTRA_TEXT)
    val uris = ShareIntentBridge.extractStreamUrisStatic(incoming)
    incoming.action = null

    inFlightTasks += 1
    val appCtx = applicationContext
    val inboxDir = File(filesDir, ShareDiskInbox.DEFAULT_DIR_NAME)
    val resolver = appCtx.contentResolver
    val queued = enqueueShare(filesDir, sharedWorkerExecutor) { scope ->
      val resolvedStreams = ShareIntentBridge.resolveStreamsWithStatsStatic(resolver, uris)
      val streamBytes = resolvedStreams.bytesByUri
      val streamMimes = LinkedHashMap<String, String>()
      for (uri in uris) {
        val resolvedType = runCatching { resolver.getType(uri) }.getOrNull()
        if (!resolvedType.isNullOrBlank()) {
          streamMimes[uri.toString()] = resolvedType
        }
      }
      val inbox = ShareDiskInbox(inboxDir)
      val writeResult = inbox.writeBatchWithStats(
        scope = scope,
        action = action,
        mimeType = mimeType,
        subject = subject,
        text = text,
        streamUris = resolvedStreams.bytesByUri.keys.toList(),
        streamBytes = streamBytes,
        streamMimeTypes = streamMimes,
        preOversizeCount = resolvedStreams.oversizeCount,
        preUnavailableCount = resolvedStreams.unavailableCount,
        preCappedCount = resolvedStreams.cappedCount,
      )
      val hasPendingAfterWrite = if (writeResult.batch == null) inbox.hasPendingManifests() else true
      mainHandler.post {
        inFlightTasks = (inFlightTasks - 1).coerceAtLeast(0)
        val batch = writeResult.batch
        if (batch == null) {
          Toast.makeText(
            appCtx,
            toastMessageForFailure(writeResult.rejectReason, hasPendingAfterWrite),
            Toast.LENGTH_SHORT,
          ).show()
          if (inFlightTasks == 0) {
            finishSilently()
          }
          return@post
        }
        if (writeResult.skippedCount > 0) {
          Toast.makeText(
            appCtx,
            "Imported ${batch.items.size} shared item(s); skipped ${writeResult.skippedCount} unsupported or oversized item(s)",
            Toast.LENGTH_SHORT,
          ).show()
        }
        val forward = Intent(appCtx, MainActivity::class.java).apply {
          addFlags(
            Intent.FLAG_ACTIVITY_NEW_TASK or
              Intent.FLAG_ACTIVITY_SINGLE_TOP or
              Intent.FLAG_ACTIVITY_CLEAR_TOP,
          )
          putExtra(ShareIntentBridge.EXTRA_FROM_SHARE_RECEIVER, batch.batchId)
        }
        appCtx.startActivity(forward)
        if (inFlightTasks == 0) {
          finishSilently()
        }
      }
    }
    if (!queued) {
      inFlightTasks -= 1
      Toast.makeText(appCtx, "Select a local workspace in AFFiNE, then share again.", Toast.LENGTH_LONG).show()
      if (inFlightTasks == 0) finishSilently()
    }
  }

  @Suppress("DEPRECATION")
  private fun finishSilently() {
    if (!isFinishing) {
      finish()
    }
    overridePendingTransition(0, 0)
  }
}
