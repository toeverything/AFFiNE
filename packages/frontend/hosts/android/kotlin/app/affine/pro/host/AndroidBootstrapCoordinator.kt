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
) {
  val isComplete: Boolean
    get() = imported && failedWorkspaceIds.isEmpty()
}

/**
 * Coordinates the Android startup migration path:
 * `LegacyLocalStorageProbe` -> `nativeImportLegacyLocalStorageProbe` ->
 * mounting allowlisted legacy local workspaces in place via `nativeConnectWorkspace`
 * (zero mounts on empty/corrupt/failed probes so deleted `.db` files never resurrect).
 */
class AndroidBootstrapCoordinator(
  private val handleProvider: () -> Long,
  private val filesDirProvider: () -> String,
) {
  fun start(
    probe: LegacyLocalStorageProbe,
    onComplete: (BootstrapOutcome) -> Unit = {},
  ) {
    probe.capture { raw ->
      onComplete(completeWithProbePayload(raw))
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
    if (!imported) {
      return BootstrapOutcome(
        imported = false,
        canCreateDefaultWorkspace = false,
        connectedWorkspaceKeys = emptyList(),
        failedWorkspaceIds = emptyList(),
        preservedLocalWorkspaceRaw = null,
      )
    }

    val canCreateDefault = NativeBridge.nativeCanCreateDefaultWorkspace(handle)
    val preservedRaw = NativeBridge.nativeGetPreservedLocalWorkspaceRaw(handle)
    val allowlistedIds = parseJsonStringArray(
      NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(handle),
    )
    val filesDir = filesDirProvider()
    val connected = mutableListOf<String>()
    val failed = mutableListOf<String>()
    for (workspaceId in allowlistedIds) {
      val key = NativeBridge.nativeConnectWorkspace(handle, filesDir, "local", workspaceId)
      if (key != null) {
        connected.add(key)
      } else {
        failed.add(workspaceId)
      }
    }
    return BootstrapOutcome(
      imported = true,
      canCreateDefaultWorkspace = canCreateDefault,
      connectedWorkspaceKeys = connected,
      failedWorkspaceIds = failed,
      preservedLocalWorkspaceRaw = preservedRaw,
    )
  }

  /**
   * Re-evaluates local workspace mounts against the current allowlist in Rust,
   * dropping obsolete failed IDs removed from the allowlist while preserving
   * already connected healthy workspace handles without reconnecting them.
   */
  fun retryFailedWorkspaces(previous: BootstrapOutcome): BootstrapOutcome {
    if (previous.isComplete || !previous.imported) {
      return previous
    }
    val handle = handleProvider()
    if (handle == 0L) {
      return previous
    }
    val currentAllowlistedIds = parseJsonStringArray(
      NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(handle),
    )
    val filesDir = filesDirProvider()
    val connected = mutableListOf<String>()
    val remainingFailed = mutableListOf<String>()
    for (workspaceId in currentAllowlistedIds) {
      val key = NativeBridge.nativeConnectWorkspace(handle, filesDir, "local", workspaceId)
      if (key != null) {
        if (!connected.contains(key)) {
          connected.add(key)
        }
      } else {
        remainingFailed.add(workspaceId)
      }
    }
    return previous.copy(
      connectedWorkspaceKeys = connected,
      failedWorkspaceIds = remainingFailed,
      preservedLocalWorkspaceRaw = NativeBridge.nativeGetPreservedLocalWorkspaceRaw(handle),
    )
  }

  /**
   * Allowlisted local workspaces that `outcome` mounted, in allowlist order, which the shell
   * lists in place of the showcase. Empty before an import or when no allowlisted workspace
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
    val ids = shellWorkspaceIds(outcome)
    val handle = handleProvider()
    if (handle != 0L) {
      for (key in outcome.connectedWorkspaceKeys) NativeBridge.nativeStorageClose(handle, key)
    }
    return ids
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
      current.isComplete && shellWorkspaceMounted -> Retry.NONE
      current.isComplete -> Retry.RESTART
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
internal class ShellBootstrapState(private val maxAutoRetries: Int) {
  @Volatile
  var outcome: BootstrapOutcome? = null
    private set

  /** A bootstrap run recorded its outcome. */
  @Volatile
  var completed: Boolean = false
    private set

  var workspaceMounted: Boolean = false
    private set

  private var inFlight = false
  private var generation = 0L
  private var autoRetries = 0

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
    inFlight = true
    generation += 1
    return generation
  }

  /** The run [run] ended without an outcome. */
  fun abandon(run: Long) {
    if (run == generation) inFlight = false
  }

  /**
   * Record the outcome of run [run]. [mount] mounts the shell workspace of the outcome and
   * returns `null` when the outcome opened none. Returns `false` for a run that a newer run
   * replaced.
   */
  fun finish(run: Long, result: BootstrapOutcome, mount: (BootstrapOutcome) -> Boolean?): Boolean {
    if (run != generation) return false
    inFlight = false
    outcome = result
    completed = true
    if (!workspaceMounted) {
      workspaceMounted = mount(result) == true
    }
    if (!wantsAutoRetry) autoRetries = 0
    return true
  }
}
