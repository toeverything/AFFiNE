package app.affine.pro.host

/**
 * Outcome of the one-shot legacy Android bootstrap sequence.
 */
data class BootstrapOutcome(
  val imported: Boolean,
  val canCreateDefaultWorkspace: Boolean,
  val connectedWorkspaceKeys: List<String>,
  val failedWorkspaceIds: List<String> = emptyList(),
  val preservedLocalWorkspaceRaw: String?,
  val probeFailure: ProbeFailure? = null,
) {
  enum class ProbeFailure { NO_RESULT, START_FAILED }

  val isComplete: Boolean
    get() = imported && failedWorkspaceIds.isEmpty()
}

/**
 * Import the WebView probe before opening any local workspace. On a verified empty
 * probe, the shell reopens its native list or registers the first database on a new
 * installation. A listed database must already exist.
 */
class AndroidBootstrapCoordinator(
  private val handleProvider: () -> Long,
  private val filesDirProvider: () -> String,
) {
  fun start(
    capture: ((String?, Boolean) -> Unit) -> Unit,
    onComplete: (BootstrapOutcome) -> Unit,
  ) {
    // A synchronous failure can leave a WebView callback in the main queue.
    var delivered = false
    fun deliver(payload: String?, failure: BootstrapOutcome.ProbeFailure?) {
      if (delivered || handleProvider() == 0L) return
      delivered = true
      val result = completeWithProbePayload(payload)
      onComplete(if (failure == null) result else result.copy(probeFailure = failure))
    }
    try {
      capture { payload, unavailable ->
        deliver(payload, if (unavailable) BootstrapOutcome.ProbeFailure.NO_RESULT else null)
      }
    } catch (e: Exception) {
      if (delivered) throw e
      deliver(null, BootstrapOutcome.ProbeFailure.START_FAILED)
    }
  }

  fun completeWithProbePayload(
    payloadJson: String?,
    allowedKeysCsv: String = "",
  ): BootstrapOutcome {
    val handle = handleProvider()
    if (handle == 0L || payloadJson.isNullOrBlank()) {
      return BootstrapOutcome(
        imported = false,
        canCreateDefaultWorkspace = false,
        connectedWorkspaceKeys = emptyList(),
        failedWorkspaceIds = emptyList(),
        preservedLocalWorkspaceRaw = null,
      )
    }
    val imported = NativeBridge.nativeImportLegacyLocalStorageProbe(
      handle,
      payloadJson,
      allowedKeysCsv,
    )
    val filesDir = filesDirProvider()
    if (!imported || allowedKeysCsv.isNotEmpty() || !NativeBridge.nativePrepareShellCatalog(
        handle, filesDir, payloadJson, System.currentTimeMillis(),
      )
    ) {
      return BootstrapOutcome(
        imported = false,
        canCreateDefaultWorkspace = false,
        connectedWorkspaceKeys = emptyList(),
        failedWorkspaceIds = emptyList(),
        preservedLocalWorkspaceRaw = null,
      )
    }

    return connectMissing(handle, filesDir, emptySet())
  }

  /** Recheck failed entries without opening a second store for a healthy workspace. */
  fun retryFailedWorkspaces(previous: BootstrapOutcome): BootstrapOutcome {
    if (previous.isComplete || !previous.imported) return previous
    val handle = handleProvider()
    if (handle == 0L) return previous
    return connectMissing(handle, filesDirProvider(), previous.connectedWorkspaceKeys.toSet())
  }

  private fun connectMissing(handle: Long, filesDir: String, healthy: Set<String>): BootstrapOutcome {
    val allowlistedIds = parseJsonStringArray(NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(handle))
    val connected = mutableListOf<String>()
    val failed = mutableListOf<String>()
    try {
      for (workspaceId in allowlistedIds) {
        val existing = "workspace:local:$workspaceId"
        val key = if (existing in healthy) existing else
          NativeBridge.nativeConnectWorkspace(handle, filesDir, "local", workspaceId)
        if (key != null) connected.add(key) else failed.add(workspaceId)
      }
      return BootstrapOutcome(
        imported = true,
        canCreateDefaultWorkspace = NativeBridge.nativeCanCreateDefaultWorkspace(handle),
        connectedWorkspaceKeys = connected,
        failedWorkspaceIds = failed,
        preservedLocalWorkspaceRaw = NativeBridge.nativeGetPreservedLocalWorkspaceRaw(handle),
      )
    } catch (failure: Throwable) {
      // No outcome reaches releaseForShell when the run aborts.
      for (key in connected) if (key !in healthy) NativeBridge.nativeStorageClose(handle, key)
      throw failure
    }
  }

  /**
   * Allowlisted local workspaces that `outcome` mounted, in allowlist order, which the shell
   * lists in place of the temporary view. Empty before an import or when no allowlisted workspace
   * mounted.
   */
  fun shellWorkspaceIds(outcome: BootstrapOutcome): List<String> {
    val handle = handleProvider()
    if (handle == 0L || !outcome.imported) return emptyList()
    return parseJsonStringArray(NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(handle))
      .filter { it.isNotEmpty() && it !in outcome.failedWorkspaceIds }
      .distinct()
  }

  /** Close each bootstrap store before the shell opens its store. */
  fun releaseForShell(outcome: BootstrapOutcome): List<String> {
    val handle = handleProvider()
    if (handle != 0L) {
      for (key in outcome.connectedWorkspaceKeys) NativeBridge.nativeStorageClose(handle, key)
    }
    return shellWorkspaceIds(outcome)
  }

  /** What a bootstrap retry runs. */
  enum class Retry {
    /** The workspace is mounted: report the current outcome. */
    NONE,
    /** Read the legacy storage and the allowlist again, then mount. */
    RESTART,
    /** Mount the allowlisted workspaces that failed before. */
    FAILED_WORKSPACES,
  }

  companion object {
    /**
     * Retry for `current`. A complete outcome without a mounted shell workspace (for example an
     * empty allowlist) reads the allowlist again, so a workspace that appears later mounts in
     * the same activity.
     */
    fun retryPlan(current: BootstrapOutcome?, shellWorkspaceMounted: Boolean): Retry = when {
      current == null || !current.imported -> Retry.RESTART
      !shellWorkspaceMounted -> Retry.RESTART
      current.isComplete -> Retry.NONE
      else -> Retry.FAILED_WORKSPACES
    }

    /** Encodes [values] as a JSON array of strings. */
    internal fun toJsonStringArray(values: List<String>): String =
      values.joinToString(separator = ",", prefix = "[", postfix = "]") { value ->
        buildString {
          append('"')
          for (ch in value) {
            when {
              ch == '"' -> append("\\\"")
              ch == '\\' -> append("\\\\")
              ch < ' ' -> append("\\u%04x".format(ch.code))
              else -> append(ch)
            }
          }
          append('"')
        }
      }

    internal fun parseJsonStringArray(rawJson: String): List<String> {
      val len = NativeBridge.nativeJsonStringArrayLen(rawJson)
      if (len <= 0) return emptyList()
      return List(len) { idx ->
        NativeBridge.nativeJsonStringArrayGet(rawJson, idx) ?: ""
      }
    }
  }
}

/**
 * Bootstrap state of one activity: the last outcome, the shell workspace mount, and the
 * automatic retries that the lifecycle entries (`onResume`, `onNewIntent`) start.
 *
 * A run is numbered when it begins, and only the newest run records its outcome. The lifecycle
 * entries retry as [AndroidBootstrapCoordinator.retryPlan] plans while no shell workspace is
 * mounted (an incomplete outcome, an allowlist without a workspace yet, or a mount that
 * failed), at most [maxAutoRetries] times in a row. A manual retry and a mounted workspace
 * reset that count.
 */
internal class ShellBootstrapState(
  private val maxAutoRetries: Int,
  private val cancelRetry: (Runnable) -> Unit = {},
) {
  @Volatile
  var outcome: BootstrapOutcome? = null
    private set

  /** A bootstrap run recorded its outcome. */
  @Volatile
  var completed: Boolean = false
    private set

  @Volatile
  var workspaceMounted: Boolean = false
    private set

  // A failed mount must not block shares for the workspace that the shell shows.
  val shareOutcome: BootstrapOutcome?
    get() = outcome?.takeIf { workspaceMounted && it.imported && it.connectedWorkspaceKeys.isNotEmpty() }

  fun shareTarget(handle: Long, filesDir: String, scope: String?): ShareIntentBridge.ShareDrainTarget {
    val result = shareOutcome
    if (result != null && scope != null) {
      val key = NativeBridge.nativeBeginShellShareBatch(handle, filesDir, scope)
      if (key != null && key in result.connectedWorkspaceKeys) {
        return ShareIntentBridge.ShareDrainTarget.DurableWorkspace(key, scope)
      }
    }
    return ShareIntentBridge.ShareDrainTarget.PendingBootstrap
  }

  private var inFlight = false
  private var generation = 0L
  private var autoRetries = 0
  private var resumed = false
  private var pending: Runnable? = null

  fun onResume() {
    resumed = true
  }

  fun onPause() {
    resumed = false
    cancelPending()
  }

  fun onDestroy() {
    onPause()
    inFlight = false
  }

  private fun cancelPending() {
    pending?.let(cancelRetry)
    pending = null
  }

  /** The probe can still supply a result after resume, even when no task is queued. */
  val probeRetryPending: Boolean
    get() = outcome?.probeFailure != null && !workspaceMounted && autoRetries < maxAutoRetries

  /** Both the first result and resume can arrive last. Queue at most one retry for this run. */
  fun scheduleProbeRetry(post: (Runnable, Long) -> Unit, retry: () -> Unit) {
    if (!resumed || inFlight || pending != null || !probeRetryPending) return
    val run = generation
    val task = object : Runnable {
      override fun run() {
        if (pending !== this) return
        pending = null
        if (resumed && generation == run && !inFlight) retry()
      }
    }
    pending = task
    post(task, 250L shl autoRetries)
  }

  val retryPlan: AndroidBootstrapCoordinator.Retry
    get() = AndroidBootstrapCoordinator.retryPlan(outcome, workspaceMounted)

  /** The lifecycle entries retry while a recorded outcome leaves no shell workspace mounted. */
  val wantsAutoRetry: Boolean
    get() = completed && retryPlan != AndroidBootstrapCoordinator.Retry.NONE

  /**
   * `onResume` and `onNewIntent`: run [retry] while the bootstrap is not done and automatic
   * retries remain, else [drainShares].
   */
  fun onLifecycleEntry(retry: () -> Unit, drainShares: () -> Unit) {
    if (wantsAutoRetry && autoRetries < maxAutoRetries) retry() else drainShares()
  }

  /**
   * Begin a run and return its number, or `null` while a run is in flight or after
   * [maxAutoRetries] automatic retries.
   */
  fun begin(manual: Boolean): Long? {
    if (inFlight) return null
    if (manual) {
      autoRetries = 0
    } else {
      if (autoRetries >= maxAutoRetries) return null
      autoRetries += 1
    }
    cancelPending()
    inFlight = true
    generation += 1
    return generation
  }

  /**
   * Record the outcome of run [run]. [mount] mounts the shell workspace of the outcome and
   * returns `null` when the outcome opened none. Returns `false` for a run that a newer run
   * replaced.
   */
  fun finish(run: Long, result: BootstrapOutcome, mount: (BootstrapOutcome) -> Boolean?): Boolean {
    if (!inFlight || run != generation) return false
    inFlight = false
    val changed = outcome?.connectedWorkspaceKeys != result.connectedWorkspaceKeys
    outcome = result
    completed = true
    if (!workspaceMounted || changed) {
      workspaceMounted = mount(result) == true
    }
    if (!wantsAutoRetry) autoRetries = 0
    return true
  }
}
