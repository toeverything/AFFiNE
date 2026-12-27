package app.affine.pro.host

import android.annotation.TargetApi
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.pdf.PdfRenderer
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.text.InputType
import android.text.Layout
import android.text.StaticLayout
import android.text.TextDirectionHeuristics
import android.text.TextPaint
import java.text.BreakIterator
import android.util.SparseArray
import android.view.ActionMode
import android.view.Choreographer
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewStructure
import android.view.WindowInsets
import android.view.WindowInsetsAnimation
import android.view.WindowInsetsController
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityManager
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeProvider
import android.view.autofill.AutofillManager
import android.view.autofill.AutofillValue
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.CompletionInfo
import android.view.inputmethod.CorrectionInfo
import android.view.inputmethod.CursorAnchorInfo
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.ExtractedText
import android.view.inputmethod.ExtractedTextRequest
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputContentInfo
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.TextAttribute
import android.widget.FrameLayout
import android.widget.Magnifier
import android.window.BackEvent
import android.window.OnBackAnimationCallback
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher

object NativeBridge {
  init {
    System.loadLibrary("affine_android_host")
  }

  private val wakeupListeners = java.util.concurrent.ConcurrentHashMap<Long, () -> Unit>()

  fun registerWakeupListener(handle: Long, listener: () -> Unit) {
    if (handle != 0L) {
      wakeupListeners[handle] = listener
    }
  }

  fun unregisterWakeupListener(handle: Long) {
    if (handle != 0L) {
      wakeupListeners.remove(handle)
    }
  }

  @JvmStatic
  fun onNativeWakeup(handle: Long) {
    wakeupListeners[handle]?.invoke()
  }

  external fun nativeShouldExposeAutofill(sdkInt: Int): Boolean
  external fun nativeCreateHost(): Long
  external fun nativeDestroyHost(handle: Long)
  external fun nativeSetHasBackDestination(handle: Long, hasDestination: Boolean)
  external fun nativeOnSurfaceCreated(handle: Long, surface: Surface)
  external fun nativeOnSurfaceChanged(handle: Long, format: Int, widthPx: Int, heightPx: Int)
  external fun nativeOnSurfaceDestroyed(handle: Long)
  external fun nativeRequestFrame(handle: Long)
  external fun nativeGetSurfaceGeneration(handle: Long): Long
  external fun nativeIsSurfaceReady(handle: Long): Boolean
  external fun nativeHasPendingFrame(handle: Long): Boolean
  external fun nativeGetFrameCount(handle: Long): Long
  external fun nativeGetRenderBackend(handle: Long): Int
  external fun nativeOnSurfaceInsetsPx(
    handle: Long,
    safeTopPx: Int,
    safeRightPx: Int,
    safeBottomPx: Int,
    safeLeftPx: Int,
    imeBottomPx: Int,
    density: Float,
  )
  external fun nativeOnFrameTick(handle: Long, frameTimeNanos: Long): Int

  external fun nativeAudioHasPendingCommands(handle: Long, probesAllowed: Boolean): Boolean
  external fun nativeAudioNextCommand(handle: Long, probesAllowed: Boolean, output: LongArray): Boolean
  external fun nativeAudioResourceSize(handle: Long, scope: Long, resource: Long, play: Long): Long
  external fun nativeAudioReadAt(
    handle: Long, scope: Long, resource: Long, play: Long,
    position: Long, buffer: ByteArray, offset: Int, size: Int,
  ): Int
  external fun nativeAudioDeliverProbeReady(
    handle: Long, scope: Long, resource: Long, durationSecs: Double, waveform: FloatArray,
  ): Boolean
  external fun nativeAudioDeliverProbeFailed(handle: Long, scope: Long, resource: Long): Boolean
  external fun nativeAudioPlaybackState(
    handle: Long, scope: Long, resource: Long, play: Long, event: Int,
    positionMs: Long, durationMs: Long, rate: Float,
  ): Boolean
  external fun nativeAudioPauseForLifecycle(
    handle: Long, scope: Long, resource: Long, play: Long, positionMs: Long,
  ): Boolean
  external fun nativeOnBackGesturePhase(
    handle: Long,
    phaseCode: Int,
    progress: Float,
  ): Boolean
  external fun nativeOnCommitText(handle: Long, text: String, newCursorPosition: Int)
  external fun nativeOnSetComposingText(handle: Long, text: String, newCursorPosition: Int)
  external fun nativeOnSetComposingRegion(handle: Long, start: Int, end: Int)
  external fun nativeOnFinishComposingText(handle: Long)
  external fun nativeOnSetSelection(handle: Long, start: Int, end: Int)
  external fun nativeOnDeleteSurroundingText(handle: Long, beforeLen: Int, afterLen: Int)
  external fun nativeOnDeleteSurroundingTextInCodePoints(
    handle: Long,
    beforeLen: Int,
    afterLen: Int,
  ): Boolean
  external fun nativeOnReplaceText(
    handle: Long,
    start: Int,
    end: Int,
    text: String,
    newCursorPosition: Int,
  ): Boolean
  external fun nativeGetUtf16Length(handle: Long): Int
  external fun nativeGetUtf16Text(handle: Long): String
  external fun nativeHasPendingTimer(handle: Long): Boolean
  external fun nativeNextTimerDelayMs(handle: Long): Long
  external fun nativeIsDarkTheme(handle: Long): Boolean
  external fun nativeGetUtf16Unit(handle: Long, index: Int): Int
  external fun nativeGetSelectionStart(handle: Long): Int
  external fun nativeGetSelectionEnd(handle: Long): Int
  external fun nativeGetComposingStart(handle: Long): Int
  external fun nativeGetComposingEnd(handle: Long): Int

  // Legacy localStorage upgrade import & rollback write-back (zero IndexedDB).
  external fun nativeIsAllowedLegacyLocalStorageKey(key: String): Boolean
  external fun nativeFilterLegacyLocalStorageProbe(rawJson: String): String?
  external fun nativeImportLegacyLocalStorageProbe(
    handle: Long,
    payloadJson: String,
    allowedKeysCsv: String,
  ): Boolean
  external fun nativeIncomingShareScope(filesDir: String): String?
  external fun nativeBeginShellShareBatch(handle: Long, filesDir: String, scope: String): String?
  external fun nativePrepareShellCatalog(
    handle: Long,
    filesDir: String,
    payloadJson: String,
    nowMs: Long,
  ): Boolean
  external fun nativeCanCreateDefaultWorkspace(handle: Long): Boolean
  external fun nativeGetAllowlistedWorkspaceIdsJson(handle: Long): String
  external fun nativeGetPreservedLocalWorkspaceRaw(handle: Long): String?
  external fun nativePlanLegacyLocalStorageWriteBack(handle: Long): String?
  external fun nativeVerifyLegacyWriteBack(
    expectedSetJson: String,
    expectedRemoveJson: String,
    readbackJson: String,
  ): Boolean

  // In-place SQLite WAL co-storage (allowlist-only, never scans disk *.db).
  external fun nativeConnectWorkspace(
    handle: Long,
    filesDir: String,
    peer: String,
    spaceId: String,
  ): String?
  external fun nativeOpenUserspace(
    handle: Long,
    filesDir: String,
    peer: String,
    userId: String,
  ): String?
  external fun nativeStoragePushUpdateB64(
    handle: Long,
    connectionKey: String,
    docId: String,
    updateB64: String,
    nowMs: Long,
  ): Long
  external fun nativeStorageGetDocB64(
    handle: Long,
    connectionKey: String,
    docId: String,
  ): String?
  external fun nativeStorageGetBlobB64(
    handle: Long,
    connectionKey: String,
    blobKey: String,
  ): String?
  external fun nativeStorageCheckpoint(handle: Long, connectionKey: String): Boolean
  external fun nativeStorageCheckpointAllPassive(handle: Long): Int
  external fun nativeStorageClose(handle: Long, connectionKey: String): Boolean

  // Jetpack Preferences DataStore (`auth-sessions`) & `v1:` AES-GCM auth contract.
  external fun nativeCanonicalEndpoint(endpoint: String): String
  external fun nativeAuthTokenKey(endpoint: String): String
  external fun nativeKeystoreAlias(endpoint: String): String
  external fun nativeDataStoreGetString(filesDir: String, key: String): String?
  external fun nativeDataStoreGetOrCreateString(
    filesDir: String,
    key: String,
    candidateValue: String,
  ): String
  external fun nativeDataStoreSetString(filesDir: String, key: String, value: String): Boolean
  external fun nativeValidateV1Ciphertext(encoded: String): Boolean
  external fun nativeExtractJsonStringField(json: String, field: String): String?

  // Cloud runtime (`src/cloud/`, `src/jni_cloud.rs`), driven by `CloudHostBridge`.
  external fun nativeSetNetworkUnmetered(handle: Long, unmetered: Boolean)
  external fun nativeCloudCreate(filesDir: String, installationId: String, deviceName: String?): Long
  external fun nativeCloudClose(handle: Long)
  external fun nativeCloudDestroy(handle: Long)
  external fun nativeCloudNextCall(handle: Long): Long
  external fun nativeCloudCallKind(handle: Long, call: Long): Int
  external fun nativeCloudCallConnection(handle: Long, call: Long): Long
  external fun nativeCloudCallText(handle: Long, call: Long, field: Int): String?
  external fun nativeCloudCallBody(handle: Long, call: Long): ByteArray?
  external fun nativeCloudCallRelease(handle: Long, call: Long)
  external fun nativeCloudComplete(
    handle: Long,
    call: Long,
    status: Long,
    headers: String?,
    body: ByteArray?,
  ): Boolean
  external fun nativeCloudStreamHead(
    handle: Long,
    stream: Long,
    status: Long,
    headers: String?,
  ): Boolean
  external fun nativeCloudStreamChunk(
    handle: Long,
    stream: Long,
    chunk: ByteArray?,
    length: Int,
  ): Int
  external fun nativeCloudStreamEnd(
    handle: Long,
    stream: Long,
    ok: Boolean,
  ): Boolean
  external fun nativeCloudRestore(handle: Long, nowMs: Long): Boolean
  external fun nativeCloudStartOAuth(handle: Long, origin: String, provider: String, nowMs: Long): Boolean
  external fun nativeCloudSignIn(handle: Long, origin: String, action: Int, text: String?, nowMs: Long): Boolean
  external fun nativeCloudOpenUrl(handle: Long, url: String, nowMs: Long): Boolean
  external fun nativeCloudRefresh(handle: Long, origin: String, userId: String, nowMs: Long): Boolean
  external fun nativeCloudSignOut(
    handle: Long,
    origin: String,
    userId: String,
    pendingUnsynced: Long,
    choice: Int,
    nowMs: Long,
): Boolean
  external fun nativeCloudCompleteLocalCopySignOut(handle: Long, origin: String, userId: String, nowMs: Long): Boolean
  external fun nativeCloudConnectWorkspace(
    handle: Long,
    origin: String,
    userId: String,
    workspaceId: String,
    nowMs: Long,
  ): Boolean
  external fun nativeCloudDisconnectWorkspace(
    handle: Long,
    origin: String,
    userId: String,
    workspaceId: String,
    nowMs: Long,
): Boolean
  external fun nativeCloudTick(handle: Long, nowMs: Long): Boolean
  external fun nativeCloudAuthAttempt(handle: Long): Long
  external fun nativeCloudSocketEvent(
    handle: Long,
    connection: Long,
    kind: Int,
    data: ByteArray?,
    nowMs: Long,
  ): Boolean
  external fun nativeJsonStringArrayLen(json: String): Int
  external fun nativeJsonStringArrayGet(json: String, index: Int): String?

  // Native selection teardrop handles, magnifier loupe, and context action menu.
  external fun nativeSetSelectionViewport(
    handle: Long,
    width: Float,
    height: Float,
    density: Float,
  )
  external fun nativeUpdateSelectionOverlay(
    handle: Long,
    startX: Float,
    startY: Float,
    endX: Float,
    endY: Float,
    lineHeight: Float,
    directionCode: Int,
    hasSelection: Boolean,
  )
  external fun nativeApplyTextDragEndpoints(
    handle: Long,
    startX: Float,
    startY: Float,
    endX: Float,
    endY: Float,
    lineHeight: Float,
    directionCode: Int,
    activeHandleCode: Int,
  )
  external fun nativeSelectionBeginDrag(handle: Long, touchX: Float, touchY: Float): Int
  external fun nativeSelectionEndDrag(handle: Long): Boolean
  external fun nativeSelectionCancelDrag(handle: Long)
  external fun nativeClearSelectionOverlay(handle: Long)
  external fun nativeGetSelectionOverlayJson(handle: Long): String
  external fun nativeGetSelectionOverlayGeometry(handle: Long): FloatArray?
  external fun nativeFillSelectionOverlayGeometry(handle: Long, outBuffer: FloatArray): Boolean

  // Surface recreation state preservation, effective IME insets, and Vulkan -> GLES3 recovery.
  external fun nativeSetSurfaceScrollOffset(handle: Long, scrollX: Float, scrollY: Float)
  external fun nativeGetSurfaceScrollY(handle: Long): Float
  external fun nativeGetSurfaceDensity(handle: Long): Float
  external fun nativeGetTextureGeneration(handle: Long): Long
  external fun nativeGetEffectiveImeBottomDp(handle: Long): Float
  external fun nativeSelectRenderBackend(
    handle: Long,
    vulkanAvailable: Boolean,
    gles3Available: Boolean,
  ): Int
  external fun nativeReportVulkanDeviceLost(handle: Long): Int

  // API 26+ AutofillManager virtual view structure and value write-back.
  external fun nativeConfigureAutofillSdk(handle: Long, sdkInt: Int): Boolean
  external fun nativeUpsertAutofillField(
    handle: Long,
    autofillId: Int,
    kindCode: Int,
    left: Int,
    top: Int,
    right: Int,
    bottom: Int,
    masked: Boolean,
    valueLen: Int,
  ): Boolean
  external fun nativeFocusAutofillField(handle: Long, autofillId: Int): Int
  external fun nativeGetFocusedAutofillFieldId(handle: Long): Int
  external fun nativeSetAutofillFieldText(handle: Long, autofillId: Int, text: String): Boolean
  external fun nativeApplyAutofillValue(handle: Long, autofillId: Int, value: String): Boolean
  external fun nativeGetAutofillValue(handle: Long, autofillId: Int): String?
  external fun nativeGetAutofillValueByKind(handle: Long, kindCode: Int): String?
  external fun nativeCommitAutofill(handle: Long): Boolean
  external fun nativeCancelAutofill(handle: Long): Boolean
  external fun nativeClearAutofillFields(handle: Long)
  external fun nativeGetAutofillStructureJson(handle: Long): String

  // Predictive back API-level dispatch and destination navigation stack.
  external fun nativeBackDispatchMode(sdkInt: Int): Int
  external fun nativePushDestination(handle: Long, route: String): Boolean
  external fun nativeGetCurrentDestination(handle: Long): String?
  external fun nativeSetBackStackDepth(handle: Long, depth: Int)
  external fun nativeGetBackStackDepth(handle: Long): Int

  // Native PdfRenderer page validation, cache key, and ARGB_8888 -> RGBA8 conversion.
  external fun nativeValidatePdfPageRequest(
    pageIndex: Int,
    pageCount: Int,
    widthPx: Int,
    heightPx: Int,
  ): Boolean
  external fun nativePdfPageCacheKey(
    docId: String,
    pageIndex: Int,
    widthPx: Int,
    heightPx: Int,
    dpiBucket: Int,
  ): String
  external fun nativePdfConvertArgbToRgba(
    argbPixels: IntArray,
    widthPx: Int,
    heightPx: Int,
  ): ByteArray?

  // Live pure-Rust GPU BlockSuite editor mount, touch/key dispatch, and H-S2 IME sync.
  external fun nativeLoadShowcaseDocument(handle: Long)
  external fun nativeResetEmptyDocument(handle: Long)
  external fun nativeSetFormFactor(handle: Long, smallestWidthDp: Int)
  external fun nativeIsEdgelessReadonly(handle: Long): Boolean
  external fun nativeIsDatabaseReadonly(handle: Long): Boolean
  external fun nativeIsPageReadonly(handle: Long): Boolean
  external fun nativeSetEditorMode(handle: Long, modeCode: Int)
  external fun nativeOnTouchEvent(
    handle: Long,
    pointerId: Long,
    phase: Int,
    xDp: Float,
    yDp: Float,
    eventTimeMs: Long,
  )
  external fun nativeOnScrollWheel(
    handle: Long,
    xDp: Float,
    yDp: Float,
    deltaX: Float,
    deltaY: Float,
  )

  external fun nativeApplyCloudEvent(handle: Long, json: String): Boolean
  external fun nativeTakeExport(handle: Long): ByteArray?
  external fun nativeExportIsCurrent(handle: Long, generation: Long): Boolean
  external fun nativeFinishExport(handle: Long, generation: Long, outcome: Int)
  external fun nativeTakeMediaRequest(handle: Long): Int
  external fun nativeIngestMedia(
    handle: Long, request: Int, name: String, mime: String, bytes: ByteArray,
  ): Boolean
  external fun nativeShellHasBackDestination(handle: Long): Boolean
  external fun nativeTakeShellHaptic(handle: Long): Int
  external fun nativeHandleBack(handle: Long): Boolean
  external fun nativeCreateShellHost(
    languageTag: String,
    nowMs: Long,
    utcOffsetMinutes: Int,
    dark: Boolean,
  ): Long
  external fun nativeShellRoute(handle: Long): Int
  external fun nativeShellAccessibilityJson(handle: Long): String?
  external fun nativeShellAccessibilityPublishCount(handle: Long): Long
  external fun nativeShellPerformAccessibilityAction(handle: Long, nodeId: String, focus: Boolean): Int
  external fun nativeShellMountWorkspaces(
    handle: Long,
    filesDir: String,
    spaceIdsJson: String,
    nowMs: Long,
  ): Boolean
  external fun nativeShellOpenUrl(handle: Long, url: String): Boolean
  external fun nativeShellHasMountedWorkspace(handle: Long): Boolean
  external fun nativeShellFlushWorkspace(handle: Long): Long
  external fun nativeShellReleaseMemory(handle: Long): Boolean
  external fun nativeShellSetSystemDark(handle: Long, dark: Boolean): Boolean
  external fun nativeTakePendingOpenUrl(handle: Long): String?
  external fun nativeOnKeyEvent(
    handle: Long,
    keyCode: Int,
    shift: Boolean,
    ctrl: Boolean,
    alt: Boolean,
  ): Boolean
  external fun nativeGetTextInputChangeSeq(handle: Long): Long
  external fun nativeGetFocusedBlockHash(handle: Long): Long
  external fun nativeGetImeTargetHash(handle: Long): Long
  external fun nativeWantsSoftwareKeyboard(handle: Long): Boolean
  external fun nativeTakeSoftwareKeyboardRequest(handle: Long): Boolean
  external fun nativeWantsCodeInput(handle: Long): Boolean
  external fun nativeGetCaretRectDpX(handle: Long): Float
  external fun nativeGetCaretRectDpY(handle: Long): Float
  external fun nativeGetCaretRectDpHeight(handle: Long): Float

  // Document-level selection geometry, cross-block drag, authoritative actions, and multi-MIME clipboard.
  external fun nativeFillDocumentSelectionGeometry(handle: Long, outBuffer: FloatArray): Boolean
  external fun nativeGetSelectionMenuRequestSeq(handle: Long): Long
  external fun nativeDocSelectionBeginDrag(handle: Long, handleKind: Int): Boolean
  external fun nativeDocSelectionUpdateDrag(handle: Long, xDp: Float, yDp: Float): Boolean
  external fun nativeDocSelectionEndDrag(handle: Long)
  external fun nativeDocSelectionCancelDrag(handle: Long)
  external fun nativeSelectionActionCopy(handle: Long)
  external fun nativeSelectionActionCut(handle: Long)
  external fun nativeSelectionActionPaste(
    handle: Long,
    plain: String?,
    html: String?,
    markdown: String?,
    snapshot: String?,
  )
  external fun nativeSelectionActionSelectAll(handle: Long)
  external fun nativeTakePendingClipboardJson(handle: Long): String?
  external fun nativeSetPageReadonly(handle: Long, readonly: Boolean)
  external fun nativeShareEnqueue(
    handle: Long,
    id: String,
    kind: Int,
    title: String,
    content: String,
    mimeType: String,
  ): Boolean
  external fun nativeShareEnqueueBytes(
    handle: Long,
    id: String,
    kind: Int,
    title: String,
    content: String,
    mimeType: String,
    attachmentBytes: ByteArray?,
  ): Boolean
  external fun nativeSharePendingCount(handle: Long): Int
  external fun nativeShareIsConsumed(handle: Long, id: String): Boolean
  external fun nativeShareIsDurablyCommitted(
    handle: Long,
    workspaceStorageKey: String,
    shareId: String,
  ): Boolean
  external fun nativeShareDrainJson(handle: Long): String?
  external fun nativeGetActivePageSnapshotJson(handle: Long): String?
  external fun nativeIngestSharedItems(
    handle: Long,
    targetWorkspaceKey: String = "",
    targetDocId: String = "",
    nowMs: Long = 0L,
    shareScope: String? = null,
  ): Int
}

private fun drainPendingOpenUrl(context: Context, handle: Long) {
  if (handle == 0L) return
  while (true) {
    val pendingUrl = NativeBridge.nativeTakePendingOpenUrl(handle)?.trim()
    if (pendingUrl.isNullOrEmpty()) break
    if (pendingUrl.startsWith("https://") || pendingUrl.startsWith("http://")) {
      runCatching {
        context.startActivity(
          android.content.Intent(
            android.content.Intent.ACTION_VIEW,
            android.net.Uri.parse(pendingUrl),
          ).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK),
        )
      }
    }
  }
}

/**
 * Testable clipboard bridge wrapping Android `ClipboardManager` so `Copy`, `Cut`,
 * and `Paste` interact with the system clipboard without losing text on `Cut`.
 */
interface HostClipboard {
  fun setPlainText(label: String, text: String): Boolean
  fun getPlainText(): String?
  fun hasPlainText(): Boolean = !getPlainText().isNullOrEmpty()
  fun setRichClip(label: String, plain: String, html: String?): Boolean =
    setPlainText(label, plain)
  fun getRichClip(): Pair<String?, String?> = Pair(getPlainText(), null)
}

class AndroidClipboardAdapter(
  private val manager: ClipboardManager?,
) : HostClipboard {
  override fun setPlainText(label: String, text: String): Boolean {
    val cm = manager ?: return false
    return try {
      cm.setPrimaryClip(ClipData.newPlainText(label, text))
      true
    } catch (_: Throwable) {
      false
    }
  }

  override fun setRichClip(label: String, plain: String, html: String?): Boolean {
    val cm = manager ?: return false
    if (!html.isNullOrEmpty()) {
      try {
        cm.setPrimaryClip(ClipData.newHtmlText(label, plain, html))
        return true
      } catch (_: Throwable) {
        // Fall back to plain text if oversized HTML exceeds Binder transaction limits.
      }
    }
    return setPlainText(label, plain)
  }

  override fun getPlainText(): String? {
    val cm = manager ?: return null
    return try {
      val clip = cm.primaryClip ?: return null
      if (clip.itemCount <= 0) return null
      clip.getItemAt(0)?.text?.toString()
    } catch (_: Throwable) {
      null
    }
  }

  override fun getRichClip(): Pair<String?, String?> {
    val cm = manager ?: return Pair(null, null)
    return try {
      val clip = cm.primaryClip ?: return Pair(null, null)
      if (clip.itemCount <= 0) return Pair(null, null)
      val item = clip.getItemAt(0) ?: return Pair(null, null)
      Pair(item.text?.toString(), item.htmlText)
    } catch (_: Throwable) {
      Pair(null, null)
    }
  }

  override fun hasPlainText(): Boolean {
    val cm = manager ?: return false
    return try {
      if (!cm.hasPrimaryClip()) return false
      val desc = cm.primaryClipDescription ?: return false
      desc.hasMimeType(ClipDescription.MIMETYPE_TEXT_PLAIN) ||
        desc.hasMimeType(ClipDescription.MIMETYPE_TEXT_HTML)
    } catch (_: Throwable) {
      false
    }
  }
}

/**
 * Pure Kotlin IME controller backed directly by `AndroidHostState` over JNI as
 * the single source of truth for text, selection, and composing spans.
 */
class AffineImeController(
  private val handleProvider: () -> Long,
  private val onMutated: () -> Unit,
  private val onTextEdited: (String) -> Unit,
) {
  constructor(handleProvider: () -> Long) : this(handleProvider, {}, {})
  constructor(handleProvider: () -> Long, onMutated: () -> Unit) : this(handleProvider, onMutated, {})

  fun currentText(): String = readText()

  fun commitText(text: String, newCursorPosition: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    NativeBridge.nativeOnCommitText(handle, text, newCursorPosition)
    onMutated()
    onTextEdited(currentText())
    return true
  }

  fun setComposingText(text: String, newCursorPosition: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    NativeBridge.nativeOnSetComposingText(handle, text, newCursorPosition)
    onMutated()
    onTextEdited(currentText())
    return true
  }

  fun setComposingRegion(start: Int, end: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    NativeBridge.nativeOnSetComposingRegion(handle, start, end)
    onMutated()
    return true
  }

  fun finishComposingText(): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    val hadComposing = NativeBridge.nativeGetComposingStart(handle) >= 0
    NativeBridge.nativeOnFinishComposingText(handle)
    if (hadComposing) {
      onMutated()
      onTextEdited(currentText())
    }
    return true
  }

  fun setSelection(start: Int, end: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    if (
      start == NativeBridge.nativeGetSelectionStart(handle) &&
      end == NativeBridge.nativeGetSelectionEnd(handle)
    ) {
      return true
    }
    NativeBridge.nativeOnSetSelection(handle, start, end)
    onMutated()
    return true
  }

  fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L || beforeLength < 0 || afterLength < 0) return false
    NativeBridge.nativeOnDeleteSurroundingText(handle, beforeLength, afterLength)
    onMutated()
    onTextEdited(currentText())
    return true
  }

  fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L || beforeLength < 0 || afterLength < 0) return false
    val ok = NativeBridge.nativeOnDeleteSurroundingTextInCodePoints(handle, beforeLength, afterLength)
    if (ok) {
      onMutated()
      onTextEdited(currentText())
    }
    return ok
  }

  fun replaceText(start: Int, end: Int, text: String, newCursorPosition: Int): Boolean {
    val handle = handleProvider()
    if (handle == 0L || start < 0 || end < 0) return false
    val ok = NativeBridge.nativeOnReplaceText(handle, start, end, text, newCursorPosition)
    if (ok) {
      onMutated()
      onTextEdited(currentText())
    }
    return ok
  }

  fun readText(): String {
    val handle = handleProvider()
    if (handle == 0L) return ""
    return NativeBridge.nativeGetUtf16Text(handle)
  }

  fun selectionStart(): Int {
    val handle = handleProvider()
    return if (handle == 0L) 0 else NativeBridge.nativeGetSelectionStart(handle)
  }

  fun selectionEnd(): Int {
    val handle = handleProvider()
    return if (handle == 0L) 0 else NativeBridge.nativeGetSelectionEnd(handle)
  }

  fun composingStart(): Int {
    val handle = handleProvider()
    return if (handle == 0L) -1 else NativeBridge.nativeGetComposingStart(handle)
  }

  fun composingEnd(): Int {
    val handle = handleProvider()
    return if (handle == 0L) -1 else NativeBridge.nativeGetComposingEnd(handle)
  }

  fun getTextBeforeCursor(length: Int): String {
    if (length <= 0) return ""
    val text = readText()
    val selStart = selectionStart().coerceIn(0, text.length)
    val take = length.coerceAtMost(selStart)
    return text.substring(selStart - take, selStart)
  }

  fun getTextAfterCursor(length: Int): String {
    if (length <= 0) return ""
    val text = readText()
    val selEnd = selectionEnd().coerceIn(0, text.length)
    val take = length.coerceAtMost(text.length - selEnd)
    return text.substring(selEnd, selEnd + take)
  }

  fun getSelectedText(): String? {
    val text = readText()
    val selStart = selectionStart().coerceIn(0, text.length)
    val selEnd = selectionEnd().coerceIn(selStart, text.length)
    return if (selStart == selEnd) null else text.substring(selStart, selEnd)
  }

  fun sendKeyEvent(keyCode: Int, shift: Boolean, ctrl: Boolean, alt: Boolean): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    val handled = NativeBridge.nativeOnKeyEvent(handle, keyCode, shift, ctrl, alt)
    if (handled) {
      onMutated()
      onTextEdited(currentText())
    }
    return handled
  }

  fun textInputChangeSeq(): Long {
    val handle = handleProvider()
    return if (handle == 0L) 0L else NativeBridge.nativeGetTextInputChangeSeq(handle)
  }

  fun focusedBlockHash(): Long {
    val handle = handleProvider()
    return if (handle == 0L) 0L else NativeBridge.nativeGetFocusedBlockHash(handle)
  }
}

/**
 * Direct `InputConnection` implementation backed solely by `AffineImeController`
 * and Rust `AndroidHostState` with zero Kotlin `Editable` mirror buffer.
 */
class AffineInputConnection(
  private val ime: AffineImeController,
  private val onContextMenuAction: (Int) -> Boolean = { false },
  private val onCursorUpdatesRequested: (Int) -> Unit = {},
  private val isActiveSession: () -> Boolean = { true },
) : InputConnection {
  private var batchEditDepth: Int = 0
  private var cursorUpdateMonitor: Boolean = false

  override fun getTextBeforeCursor(n: Int, flags: Int): CharSequence = ime.getTextBeforeCursor(n)

  override fun getTextAfterCursor(n: Int, flags: Int): CharSequence = ime.getTextAfterCursor(n)

  override fun getSelectedText(flags: Int): CharSequence? = ime.getSelectedText()

  override fun getCursorCapsMode(reqModes: Int): Int = 0

  override fun getExtractedText(request: ExtractedTextRequest?, flags: Int): ExtractedText {
    val text = ime.readText()
    return ExtractedText().apply {
      this.text = text
      startOffset = 0
      selectionStart = ime.selectionStart().coerceIn(0, text.length)
      selectionEnd = ime.selectionEnd().coerceIn(selectionStart, text.length)
    }
  }

  override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean =
    if (isActiveSession()) ime.deleteSurroundingText(beforeLength, afterLength) else false

  override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
    if (isActiveSession()) ime.deleteSurroundingTextInCodePoints(beforeLength, afterLength) else false

  override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean =
    if (isActiveSession()) ime.setComposingText(text?.toString() ?: "", newCursorPosition) else false

  override fun setComposingText(
    text: CharSequence,
    newCursorPosition: Int,
    textAttribute: TextAttribute?,
  ): Boolean = if (isActiveSession()) ime.setComposingText(text.toString(), newCursorPosition) else false

  override fun setComposingRegion(start: Int, end: Int): Boolean =
    if (isActiveSession()) ime.setComposingRegion(start, end) else false

  override fun setComposingRegion(start: Int, end: Int, textAttribute: TextAttribute?): Boolean =
    if (isActiveSession()) ime.setComposingRegion(start, end) else false

  override fun finishComposingText(): Boolean =
    if (isActiveSession()) ime.finishComposingText() else false

  override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean =
    if (isActiveSession()) ime.commitText(text?.toString() ?: "", newCursorPosition) else false

  override fun commitText(
    text: CharSequence,
    newCursorPosition: Int,
    textAttribute: TextAttribute?,
  ): Boolean = if (isActiveSession()) ime.commitText(text.toString(), newCursorPosition) else false

  override fun replaceText(
    start: Int,
    end: Int,
    text: CharSequence,
    newCursorPosition: Int,
    textAttribute: TextAttribute?,
  ): Boolean = if (isActiveSession()) ime.replaceText(start, end, text.toString(), newCursorPosition) else false

  override fun setSelection(start: Int, end: Int): Boolean =
    if (isActiveSession()) ime.setSelection(start, end) else false

  override fun beginBatchEdit(): Boolean {
    batchEditDepth += 1
    return true
  }

  override fun endBatchEdit(): Boolean {
    if (batchEditDepth > 0) {
      batchEditDepth -= 1
    }
    return batchEditDepth > 0
  }

  override fun closeConnection() {
    finishComposingText()
    batchEditDepth = 0
  }

  override fun getHandler(): Handler? = null

  override fun commitCompletion(text: CompletionInfo?): Boolean = false

  override fun commitCorrection(correctionInfo: CorrectionInfo?): Boolean = false

  override fun commitContent(
    inputContentInfo: InputContentInfo,
    flags: Int,
    opts: Bundle?,
  ): Boolean = false

  override fun performEditorAction(editorAction: Int): Boolean = false

  override fun performContextMenuAction(id: Int): Boolean {
    if (!isActiveSession()) return false
    return when (id) {
      android.R.id.copy,
      android.R.id.cut,
      android.R.id.paste,
      android.R.id.selectAll -> onContextMenuAction(id)
      else -> false
    }
  }

  override fun performPrivateCommand(action: String?, data: Bundle?): Boolean = false

  override fun sendKeyEvent(event: KeyEvent?): Boolean {
    if (!isActiveSession()) return false
    if (event == null || event.action != KeyEvent.ACTION_DOWN) return false
    val isReturn = event.keyCode == KeyEvent.KEYCODE_ENTER ||
      event.keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER
    if (!isReturn && ime.composingStart() >= 0) return false
    val handled = ime.sendKeyEvent(
      keyCode = event.keyCode,
      shift = event.isShiftPressed,
      ctrl = event.isCtrlPressed,
      alt = event.isAltPressed,
    )
    if (handled) return true
    if (ime.composingStart() >= 0) return false
    val ch = event.unicodeChar
    if (ch > 0 && !event.isCtrlPressed && !event.isMetaPressed && !event.isAltPressed) {
      return ime.commitText(String(Character.toChars(ch)), 1)
    }
    return false
  }

  override fun clearMetaKeyStates(states: Int): Boolean = false

  override fun reportFullscreenMode(enabled: Boolean): Boolean = false

  override fun requestCursorUpdates(cursorUpdateMode: Int): Boolean {
    cursorUpdateMonitor = (cursorUpdateMode and InputConnection.CURSOR_UPDATE_MONITOR) != 0
    if ((cursorUpdateMode and InputConnection.CURSOR_UPDATE_IMMEDIATE) != 0 || cursorUpdateMonitor) {
      onCursorUpdatesRequested(cursorUpdateMode)
    }
    return true
  }
}

/**
 * Selection teardrop handle and magnifier coordinator backed by Rust
 * `SelectionOverlayState` without touching `SurfaceHolder.lockCanvas`.
 */
class AndroidSelectionCoordinator(
  private val handleProvider: () -> Long,
  private val onMutated: () -> Unit = {},
) {
  fun setViewport(width: Float, height: Float, density: Float) {
    val handle = handleProvider()
    if (handle == 0L) return
    NativeBridge.nativeSetSelectionViewport(handle, width, height, density)
    onMutated()
  }

  fun updateSelection(
    startX: Float,
    startY: Float,
    endX: Float,
    endY: Float,
    lineHeight: Float,
    rtl: Boolean = false,
    hasSelection: Boolean = true,
  ) {
    val handle = handleProvider()
    if (handle == 0L) return
    NativeBridge.nativeUpdateSelectionOverlay(
      handle,
      startX,
      startY,
      endX,
      endY,
      lineHeight,
      if (rtl) 1 else 0,
      hasSelection,
    )
    onMutated()
  }

  fun applyTextDragEndpoints(
    startX: Float,
    startY: Float,
    endX: Float,
    endY: Float,
    lineHeight: Float,
    rtl: Boolean = false,
    activeHandleCode: Int,
  ) {
    val handle = handleProvider()
    if (handle == 0L) return
    NativeBridge.nativeApplyTextDragEndpoints(
      handle,
      startX,
      startY,
      endX,
      endY,
      lineHeight,
      if (rtl) 1 else 0,
      activeHandleCode,
    )
    onMutated()
  }

  fun beginDrag(touchX: Float, touchY: Float): Int {
    val handle = handleProvider()
    if (handle == 0L) return 0
    val hit = NativeBridge.nativeSelectionBeginDrag(handle, touchX, touchY)
    if (hit != 0) onMutated()
    return hit
  }

  fun endDrag(): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    val hasMenu = NativeBridge.nativeSelectionEndDrag(handle)
    onMutated()
    return hasMenu
  }

  fun cancelDrag() {
    val handle = handleProvider()
    if (handle == 0L) return
    NativeBridge.nativeSelectionCancelDrag(handle)
    onMutated()
  }

  fun clear() {
    val handle = handleProvider()
    if (handle == 0L) return
    NativeBridge.nativeClearSelectionOverlay(handle)
    onMutated()
  }

  fun snapshotJson(): String {
    val handle = handleProvider()
    return if (handle == 0L) "{}" else NativeBridge.nativeGetSelectionOverlayJson(handle)
  }

  fun overlayGeometry(): FloatArray? {
    val handle = handleProvider()
    return if (handle == 0L) null else NativeBridge.nativeGetSelectionOverlayGeometry(handle)
  }

  fun fillOverlayGeometry(outBuffer: FloatArray): Boolean {
    val handle = handleProvider()
    if (handle == 0L || outBuffer.size < 24) return false
    return NativeBridge.nativeFillSelectionOverlayGeometry(handle, outBuffer)
  }

  fun performCopy(ime: AffineImeController, clipboard: HostClipboard): String? {
    val selected = ime.getSelectedText() ?: return null
    if (!clipboard.setPlainText("AFFiNE", selected)) {
      return null
    }
    return selected
  }

  fun performCut(ime: AffineImeController, clipboard: HostClipboard): String? {
    val selected = ime.getSelectedText() ?: return null
    // Always persist to the system clipboard BEFORE deleting text so Cut never loses content.
    if (!clipboard.setPlainText("AFFiNE", selected)) {
      return null
    }
    val start = ime.selectionStart()
    val end = ime.selectionEnd()
    if (start < end) {
      ime.replaceText(start, end, "", 1)
      onMutated()
    }
    return selected
  }

  fun performPaste(ime: AffineImeController, clipboard: HostClipboard): String? {
    val text = clipboard.getPlainText() ?: return null
    val start = ime.selectionStart()
    val end = ime.selectionEnd()
    if (!ime.replaceText(start, end, text, 1)) {
      return null
    }
    onMutated()
    return text
  }

  fun performSelectAll(ime: AffineImeController): Boolean {
    val len = ime.currentText().length
    if (len <= 0) return false
    val ok = ime.setSelection(0, len)
    if (ok) onMutated()
    return ok
  }

  fun handleContextMenuAction(
    id: Int,
    ime: AffineImeController,
    clipboard: HostClipboard,
  ): Boolean = when (id) {
    android.R.id.copy -> performCopy(ime, clipboard) != null
    android.R.id.cut -> performCut(ime, clipboard) != null
    android.R.id.paste -> performPaste(ime, clipboard) != null
    android.R.id.selectAll -> performSelectAll(ime)
    else -> false
  }
}

/**
 * Caret visual geometry in viewport pixels computed by Android `StaticLayout`.
 */
data class CaretBounds(
  val x: Float,
  val top: Float,
  val bottom: Float,
  val lineIndex: Int,
  val isRtlParagraph: Boolean,
) {
  val lineHeight: Float
    get() = (bottom - top).coerceAtLeast(1f)
  val midY: Float
    get() = (top + bottom) * 0.5f
}

/**
 * Single authoritative text layout contract implemented by Android `ShapedTextLayout`
 * (`StaticLayout`) on devices and deterministic proportional harnesses in JVM parity tests.
 */
interface TextLayoutAuthority {
  val cachedText: String
  fun ensureLayoutReady(text: String, viewportWidthPx: Int, density: Float): Boolean
  fun caretBounds(
    utf16Offset: Int,
    isSelectionEnd: Boolean = false,
    selStart: Int = utf16Offset,
    selEnd: Int = utf16Offset,
  ): CaretBounds?
  fun selectionEndCarets(selStart: Int, selEnd: Int): Pair<CaretBounds, CaretBounds>?
  fun fillSelectionEndCarets(selStart: Int, selEnd: Int, out: FloatArray): Boolean {
    val pair = selectionEndCarets(selStart, selEnd) ?: return false
    val (startCaret, endCaret) = pair
    out[0] = startCaret.x
    out[1] = startCaret.bottom
    out[2] = endCaret.x
    out[3] = endCaret.bottom
    out[4] = startCaret.lineHeight
    out[5] = if (startCaret.isRtlParagraph) 1f else 0f
    return true
  }
  fun closestOffset(x: Float, y: Float): Int
  fun closestOffset(x: Float, y: Float, preferredOffset: Int): Int = closestOffset(x, y)
}

/**
 * Pure Kotlin handle-drag gesture controller that keeps `TextLayoutAuthority`
 * (`ShapedTextLayout`) as the single source of truth across `ACTION_DOWN`,
 * `ACTION_MOVE` (line-midpoint vertical probe + cross-anchor `active_drag` flip),
 * `ACTION_UP`, and `ACTION_CANCEL` (never reverting to Rust fallback glyph widths).
 */
class SelectionGestureController(
  private val coordinator: AndroidSelectionCoordinator,
  private val layoutAuthority: TextLayoutAuthority,
  private val selectionStartProvider: () -> Int,
  private val selectionEndProvider: () -> Int,
  private val onSelectionChanged: (Int, Int) -> Unit,
  private val onOverlaySynced: () -> Unit = {},
) {
  private val geomBuf = FloatArray(24)
  private val dragCaretsBuf = FloatArray(8)
  var draggingHandle: Boolean = false
    private set
  private var dragAnchorOffset: Int = -1
  private var dragMovingOffset: Int = -1
  private var dragInitialHandle: Int = 0
  private var dragGrabDx: Float = 0f
  private var dragGrabDy: Float = 0f

  fun syncSelectionFromLayout(
    text: String,
    selStart: Int,
    selEnd: Int,
    viewportWidthPx: Int,
    density: Float,
  ) {
    val hasLayout = layoutAuthority.ensureLayoutReady(text, viewportWidthPx, density)
    val lo = selStart.coerceIn(0, text.length)
    val hi = selEnd.coerceIn(lo, text.length)
    if (lo < hi && hasLayout) {
      if (layoutAuthority.fillSelectionEndCarets(lo, hi, dragCaretsBuf)) {
        coordinator.updateSelection(
          startX = dragCaretsBuf[0],
          startY = dragCaretsBuf[1],
          endX = dragCaretsBuf[2],
          endY = dragCaretsBuf[3],
          lineHeight = dragCaretsBuf[4],
          rtl = dragCaretsBuf[5] >= 0.5f,
          hasSelection = true,
        )
      }
    } else if (!draggingHandle) {
      coordinator.clear()
    }
    onOverlaySynced()
  }

  fun onDown(x: Float, y: Float, density: Float): Int {
    val hit = coordinator.beginDrag(x, y)
    if (hit == 0) return 0
    draggingHandle = true
    dragInitialHandle = hit
    val selStart = selectionStartProvider()
    val selEnd = selectionEndProvider()
    dragAnchorOffset = if (hit == 1) selEnd else selStart
    val grabbedOffset = if (hit == 1) selStart else selEnd
    dragMovingOffset = grabbedOffset
    val caret = layoutAuthority.caretBounds(
      utf16Offset = grabbedOffset,
      isSelectionEnd = hit == 2,
      selStart = selStart,
      selEnd = selEnd,
    )
    if (caret != null) {
      // Anchor vertical grab offset to the visual line's vertical midpoint (never getLineBottom),
      // so multi-line line-0 handles never jump into line 1 on stationary or horizontal drags.
      dragGrabDx = caret.x - x
      dragGrabDy = caret.midY - y
    } else if (coordinator.fillOverlayGeometry(geomBuf)) {
      val ax = if (hit == 1) geomBuf[3] else geomBuf[9]
      val tipY = if (hit == 1) geomBuf[4] else geomBuf[10]
      val midY = tipY - 12f * density.coerceAtLeast(1f)
      dragGrabDx = ax - x
      dragGrabDy = midY - y
    }
    return hit
  }

  fun onMove(x: Float, y: Float): Boolean {
    if (!draggingHandle) return false
    if (dragAnchorOffset >= 0 && layoutAuthority.cachedText.isNotEmpty()) {
      val probeX = x + dragGrabDx
      val probeY = y + dragGrabDy
      val targetOff = layoutAuthority.closestOffset(probeX, probeY, dragMovingOffset)
      dragMovingOffset = targetOff
      val lo = minOf(dragAnchorOffset, targetOff)
      val hi = maxOf(dragAnchorOffset, targetOff)
      val activeHandleCode = when {
        targetOff < dragAnchorOffset -> 1
        targetOff > dragAnchorOffset -> 2
        else -> dragInitialHandle
      }
      onSelectionChanged(lo, hi)
      if (layoutAuthority.fillSelectionEndCarets(lo, hi, dragCaretsBuf)) {
        coordinator.applyTextDragEndpoints(
          startX = dragCaretsBuf[0],
          startY = dragCaretsBuf[1],
          endX = dragCaretsBuf[2],
          endY = dragCaretsBuf[3],
          lineHeight = dragCaretsBuf[4],
          rtl = dragCaretsBuf[5] >= 0.5f,
          activeHandleCode = activeHandleCode,
        )
        return true
      }
    }
    return false
  }

  fun onUp(viewportWidthPx: Int, density: Float): Boolean {
    if (!draggingHandle) return false
    draggingHandle = false
    dragAnchorOffset = -1
    dragMovingOffset = -1
    dragInitialHandle = 0
    val hasMenu = coordinator.endDrag()
    // Re-apply authoritative layout coordinates so Rust end_drag fallback never overwrites them.
    syncSelectionFromLayout(
      layoutAuthority.cachedText,
      selectionStartProvider(),
      selectionEndProvider(),
      viewportWidthPx,
      density,
    )
    return hasMenu
  }

  fun onCancel(viewportWidthPx: Int, density: Float): Boolean {
    if (!draggingHandle) return false
    draggingHandle = false
    dragAnchorOffset = -1
    dragMovingOffset = -1
    dragInitialHandle = 0
    coordinator.cancelDrag()
    syncSelectionFromLayout(
      layoutAuthority.cachedText,
      selectionStartProvider(),
      selectionEndProvider(),
      viewportWidthPx,
      density,
    )
    return true
  }
}

/**
 * Coordinates strict isolation between Autofill form fields and the authoritative
 * GPU BlockSuite editor (`H-S1`: never writes route text or Autofill credentials
 * into `AffineImeController` and never keeps a shadow copy of editor text).
 */
class HostDocumentBufferController(
  val documentStore: HostDocumentStore,
  private val imeProvider: () -> AffineImeController,
  private val autofillProvider: () -> AndroidAutofillController?,
  private val onDocumentPreviewUpdated: (String) -> Unit = {},
) {
  var lastPreviewText: String = ""
    private set

  fun isAutofillFocused(): Boolean = autofillProvider()?.focusedFieldId() != null

  fun isFocusedAutofillFieldMasked(): Boolean =
    autofillProvider()?.isFocusedFieldMasked() == true

  fun currentDocumentText(): String = imeProvider().currentText()

  fun onImeTextEdited(text: String) {
    if (isAutofillFocused()) {
      autofillProvider()?.onFocusedTextEdited(text)
    }
  }

  fun restoreDocumentBufferToIme() {
    // H-S1: Editor CRDT text is never overwritten by Autofill or host buffers.
    val liveText = imeProvider().currentText()
    lastPreviewText = liveText
    onDocumentPreviewUpdated(liveText)
  }

  fun onAutofillFocusChanged(nextFieldId: Int?) {
    autofillProvider()?.onFieldFocusChanged(nextFieldId)
  }

  fun commitAutofillSession(): Boolean = autofillProvider()?.commit() ?: false

  fun cancelAutofillSession(): Boolean = autofillProvider()?.cancel() ?: false

  fun clearAutofillFields() {
    autofillProvider()?.clearFields()
  }

  fun onRouteChanged(nextRoute: String) {
    if (documentStore.activeDocumentId == nextRoute) return
    if (isAutofillFocused()) {
      autofillProvider()?.onFieldFocusChanged(null)
    }
    documentStore.switchTo(nextRoute, "")
  }
}

/**
 * Single authoritative Android `StaticLayout` engine cached by `(text, viewportWidthPx, density)`
 * and shared by `HostTextPreviewView` and `AndroidSelectionOverlayView` so body text,
 * selection highlights, teardrop handle tips, hit-testing, and the magnified loupe are
 * 100% pixel-aligned with zero per-frame allocations during handle drags.
 */
class ShapedTextLayout(density: Float) : TextLayoutAuthority {
  val textPaint: TextPaint = TextPaint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply {
    color = Color.rgb(0x14, 0x16, 0x1C)
    textSize = 18f * density.coerceAtLeast(1f)
  }
  var paddingLeftPx: Float = 24f * density.coerceAtLeast(1f)
    private set
  var paddingTopPx: Float = 80f * density.coerceAtLeast(1f)
    private set
  override var cachedText: String = ""
    private set
  var cachedViewportWidthPx: Int = -1
    private set
  var cachedDensity: Float = density.coerceAtLeast(1f)
    private set
  var cachedLayout: StaticLayout? = null
    private set
  private val tmpPath = Path()
  private val tmpBounds = RectF()
  private val breakIterator: BreakIterator = BreakIterator.getCharacterInstance()

  fun applyClearColor(clearColorArgb: Int) {
    textPaint.color = if (isLightClearColor(clearColorArgb)) {
      Color.rgb(0x14, 0x16, 0x1C)
    } else {
      Color.rgb(0xF4, 0xF4, 0xF5)
    }
  }

  override fun ensureLayoutReady(text: String, viewportWidthPx: Int, density: Float): Boolean =
    ensureLayout(text, viewportWidthPx, density) != null

  fun ensureLayout(text: String, viewportWidthPx: Int, density: Float): StaticLayout? {
    val safeDensity = if (density.isFinite() && density > 0f) density else 1f
    val padH = 24f * safeDensity
    val contentW = (viewportWidthPx - (padH * 2f).toInt()).coerceAtLeast(120)
    if (cachedLayout != null &&
      cachedText == text &&
      cachedViewportWidthPx == viewportWidthPx &&
      cachedDensity == safeDensity
    ) {
      return cachedLayout
    }
    paddingLeftPx = padH
    paddingTopPx = 80f * safeDensity
    textPaint.textSize = 18f * safeDensity
    if (cachedText != text) {
      breakIterator.setText(text)
    }
    cachedText = text
    cachedViewportWidthPx = viewportWidthPx
    cachedDensity = safeDensity
    cachedLayout = StaticLayout.Builder.obtain(text, 0, text.length, textPaint, contentW)
      .setAlignment(Layout.Alignment.ALIGN_NORMAL)
      .setTextDirection(TextDirectionHeuristics.FIRSTSTRONG_LTR)
      .setIncludePad(false)
      .build()
    return cachedLayout
  }

  private fun visualLineForOffset(layout: StaticLayout, text: String, off: Int): Int {
    var line = layout.getLineForOffset(off)
    // Soft-wrap boundary offsets belong to the start of the next visual line.
    if (off > 0 &&
      line + 1 < layout.lineCount &&
      layout.getLineStart(line + 1) == off &&
      text[off - 1] != '\n'
    ) {
      line += 1
    }
    return line
  }

  private fun caretHorizontalPx(
    layout: StaticLayout,
    text: String,
    off: Int,
    paraRtl: Boolean,
    isSelectionEnd: Boolean,
    selStart: Int,
    selEnd: Int,
  ): Float {
    var localX = layout.getPrimaryHorizontal(off)
    if (selStart < selEnd) {
      val charIdx = if (isSelectionEnd) {
        (off - 1).coerceIn(selStart, text.length - 1)
      } else {
        off.coerceIn(0, (selEnd - 1).coerceAtLeast(0))
      }
      val charRtl = layout.isRtlCharAt(charIdx)
      if (charRtl != paraRtl) {
        localX = layout.getSecondaryHorizontal(off)
      }
    }
    return paddingLeftPx + localX
  }

  override fun caretBounds(
    utf16Offset: Int,
    isSelectionEnd: Boolean,
    selStart: Int,
    selEnd: Int,
  ): CaretBounds? {
    val layout = cachedLayout ?: return null
    val text = cachedText
    val off = utf16Offset.coerceIn(0, text.length)
    val line = visualLineForOffset(layout, text, off)
    val top = paddingTopPx + layout.getLineTop(line).toFloat()
    val bottom = paddingTopPx + layout.getLineBottom(line).toFloat()
    val paraRtl = layout.getParagraphDirection(line) == Layout.DIR_RIGHT_TO_LEFT
    val x = caretHorizontalPx(layout, text, off, paraRtl, isSelectionEnd, selStart, selEnd)
    return CaretBounds(
      x = x,
      top = top,
      bottom = bottom,
      lineIndex = line,
      isRtlParagraph = paraRtl,
    )
  }

  override fun fillSelectionEndCarets(selStart: Int, selEnd: Int, out: FloatArray): Boolean {
    val layout = cachedLayout ?: return false
    val text = cachedText
    val lo = selStart.coerceIn(0, text.length)
    val hi = selEnd.coerceIn(lo, text.length)
    val startLine = visualLineForOffset(layout, text, lo)
    val endLine = visualLineForOffset(layout, text, hi)
    val startTop = paddingTopPx + layout.getLineTop(startLine).toFloat()
    val startBottom = paddingTopPx + layout.getLineBottom(startLine).toFloat()
    val endBottom = paddingTopPx + layout.getLineBottom(endLine).toFloat()
    var startRtl = layout.getParagraphDirection(startLine) == Layout.DIR_RIGHT_TO_LEFT
    val endRtl = layout.getParagraphDirection(endLine) == Layout.DIR_RIGHT_TO_LEFT
    var startX = caretHorizontalPx(layout, text, lo, startRtl, false, lo, hi)
    var endX = caretHorizontalPx(layout, text, hi, endRtl, true, lo, hi)

    // Guard mixed BiDi single-line spans against degenerate identical X coordinates.
    if (lo < hi && startLine == endLine && kotlin.math.abs(startX - endX) < 0.5f) {
      tmpPath.reset()
      layout.getSelectionPath(lo, hi, tmpPath)
      tmpPath.computeBounds(tmpBounds, true)
      if (!tmpBounds.isEmpty) {
        val leftX = paddingLeftPx + tmpBounds.left
        val rightX = paddingLeftPx + tmpBounds.right
        val charRtl = layout.isRtlCharAt(lo.coerceIn(0, (text.length - 1).coerceAtLeast(0)))
        if (charRtl) {
          startX = rightX
          endX = leftX
          startRtl = true
        } else {
          startX = leftX
          endX = rightX
          startRtl = false
        }
      }
    }
    out[0] = startX
    out[1] = startBottom
    out[2] = endX
    out[3] = endBottom
    out[4] = (startBottom - startTop).coerceAtLeast(1f)
    out[5] = if (startRtl) 1f else 0f
    return true
  }

  override fun selectionEndCarets(selStart: Int, selEnd: Int): Pair<CaretBounds, CaretBounds>? {
    val lo = selStart.coerceIn(0, cachedText.length)
    val hi = selEnd.coerceIn(lo, cachedText.length)
    var start = caretBounds(lo, isSelectionEnd = false, selStart = lo, selEnd = hi) ?: return null
    var end = caretBounds(hi, isSelectionEnd = true, selStart = lo, selEnd = hi) ?: return null
    // Guard mixed BiDi single-line spans against degenerate identical X coordinates.
    if (lo < hi && start.lineIndex == end.lineIndex && kotlin.math.abs(start.x - end.x) < 0.5f) {
      val layout = cachedLayout
      if (layout != null) {
        tmpPath.reset()
        layout.getSelectionPath(lo, hi, tmpPath)
        tmpPath.computeBounds(tmpBounds, true)
        if (!tmpBounds.isEmpty) {
          val leftX = paddingLeftPx + tmpBounds.left
          val rightX = paddingLeftPx + tmpBounds.right
          val charRtl = layout.isRtlCharAt(lo.coerceIn(0, (cachedText.length - 1).coerceAtLeast(0)))
          if (charRtl) {
            start = start.copy(x = rightX, isRtlParagraph = true)
            end = end.copy(x = leftX, isRtlParagraph = true)
          } else {
            start = start.copy(x = leftX, isRtlParagraph = false)
            end = end.copy(x = rightX, isRtlParagraph = false)
          }
        }
      }
    }
    return start to end
  }

  private fun snapToGraphemeStart(text: String, raw: Int): Int {
    if (raw <= 0 || raw >= text.length) return raw
    if (Character.isLowSurrogate(text[raw])) {
      return (raw - 1).coerceAtLeast(0)
    }
    if (breakIterator.isBoundary(raw)) return raw
    val prev = breakIterator.preceding(raw)
    return if (prev != BreakIterator.DONE) prev else raw
  }

  override fun closestOffset(x: Float, y: Float): Int = closestOffset(x, y, -1)

  override fun closestOffset(x: Float, y: Float, preferredOffset: Int): Int {
    val layout = cachedLayout ?: return 0
    val text = cachedText
    if (text.isEmpty()) return 0
    val localX = (x - paddingLeftPx).coerceAtLeast(0f)
    val localY = (y - paddingTopPx).toInt().coerceAtLeast(0)
    val line = layout.getLineForVertical(localY)
    // Preserve the active endpoint at mixed-direction run boundaries where two logical offsets
    // share the same visual X coordinate until the drag moves past the local glyph snap tolerance.
    if (preferredOffset in 0..text.length && visualLineForOffset(layout, text, preferredOffset) == line) {
      val primX = layout.getPrimaryHorizontal(preferredOffset)
      val secX = layout.getSecondaryHorizontal(preferredOffset)
      val lineStart = layout.getLineStart(line)
      val lineEnd = layout.getLineEnd(line)
      var adjAdvance = Float.MAX_VALUE
      if (preferredOffset > lineStart) {
        val prevX = layout.getPrimaryHorizontal(preferredOffset - 1)
        val d1 = kotlin.math.abs(primX - prevX)
        val d2 = kotlin.math.abs(secX - prevX)
        if (d1 > 0.5f && d1 < adjAdvance) adjAdvance = d1
        if (d2 > 0.5f && d2 < adjAdvance) adjAdvance = d2
      }
      if (preferredOffset < lineEnd) {
        val nextX = layout.getPrimaryHorizontal(preferredOffset + 1)
        val d1 = kotlin.math.abs(nextX - primX)
        val d2 = kotlin.math.abs(nextX - secX)
        if (d1 > 0.5f && d1 < adjAdvance) adjAdvance = d1
        if (d2 > 0.5f && d2 < adjAdvance) adjAdvance = d2
      }
      if (adjAdvance == Float.MAX_VALUE) adjAdvance = 4f
      val snapTol = minOf(2.0f * cachedDensity, adjAdvance * 0.35f)
      if (kotlin.math.abs(localX - primX) <= snapTol ||
        kotlin.math.abs(localX - secX) <= snapTol
      ) {
        return snapToGraphemeStart(text, preferredOffset)
      }
    }
    val raw = layout.getOffsetForHorizontal(line, localX).coerceIn(0, text.length)
    return snapToGraphemeStart(text, raw)
  }

  fun fillSelectionPath(selStart: Int, selEnd: Int, outPath: Path): Boolean {
    outPath.reset()
    val layout = cachedLayout ?: return false
    val lo = selStart.coerceIn(0, cachedText.length)
    val hi = selEnd.coerceIn(lo, cachedText.length)
    if (lo >= hi) return false
    layout.getSelectionPath(lo, hi, outPath)
    return true
  }
}

/**
 * In-memory host document store backed by the active destination route stack so
 * `openDocument`, `navigateTo`, and predictive back `Cancel`/`Commit` preserve
 * and restore real per-document text content.
 */
class HostDocumentStore(
  initialRoute: String = "workspace/home",
  initialText: String = "",
) {
  private val documents = linkedMapOf<String, String>(initialRoute to initialText)
  var activeDocumentId: String = initialRoute
    private set

  fun saveCurrent(text: String) {
    documents[activeDocumentId] = text
  }

  fun switchTo(nextRoute: String, outgoingText: String): String {
    documents[activeDocumentId] = outgoingText
    activeDocumentId = nextRoute
    return documents.getOrPut(nextRoute) { "" }
  }

  fun readDocument(route: String): String = documents[route] ?: ""
}

internal const val DEFAULT_SURFACE_CLEAR_COLOR_ARGB: Int = 0xFFFA_FAFC.toInt()

/** What the host asks of the input method after an editor change. */
internal enum class ImeSync { NONE, RESTART, UPDATE_SELECTION }

/**
 * Decides the input method update after an editor change, or `null` when nothing changed.
 * A new IME target (another block or text field) restarts the input connection once.
 * The IME drops the text, composition, and corrections of the old target.
 * Other text changes only update the selection.
 */
internal fun imeSyncAction(
  seqChanged: Boolean,
  targetChanged: Boolean,
  wantsKeyboardChanged: Boolean,
  codeModeChanged: Boolean,
  wantsKeyboard: Boolean,
): ImeSync? = when {
  !seqChanged && !targetChanged && !wantsKeyboardChanged && !codeModeChanged -> null
  targetChanged || wantsKeyboardChanged || codeModeChanged -> ImeSync.RESTART
  wantsKeyboard -> ImeSync.UPDATE_SELECTION
  else -> ImeSync.NONE
}

internal fun isLightClearColor(argb: Int): Boolean {
  val r = ((argb ushr 16) and 0xFF) / 255.0
  val g = ((argb ushr 8) and 0xFF) / 255.0
  val b = (argb and 0xFF) / 255.0
  val luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b
  return luminance >= 0.5
}

/**
 * Pure Android `View` overlay layered above `AffineSurfaceView` in a `FrameLayout`
 * to render teardrop handles, single-authority `ShapedTextLayout` magnified loupe
 * (with `getSelectionPath` highlight and vertically centered focus), and clickable
 * `Copy | Cut | Paste` action menu pills with zero per-frame allocations and
 * without ever calling `SurfaceHolder.lockCanvas`.
 */
class AndroidSelectionOverlayView(
  context: Context,
  private val coordinator: AndroidSelectionCoordinator,
  private val shapedLayout: ShapedTextLayout,
  private val selectionStartProvider: () -> Int = { 0 },
  private val selectionEndProvider: () -> Int = { 0 },
  private val onSelectionChanged: (Int, Int) -> Unit = { _, _ -> },
  private val canPaste: () -> Boolean = { false },
  private val onActionCopy: () -> Unit = {},
  private val onActionCut: () -> Unit = {},
  private val onActionPaste: () -> Unit = {},
  private val isOverlaySuppressed: () -> Boolean = { false },
) : View(context) {
  private val handlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(235, 30, 150, 235)
    style = Paint.Style.FILL
  }
  private val selectionHighlightPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(56, 30, 150, 235)
    style = Paint.Style.FILL
  }
  private val loupeBgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.rgb(0xFA, 0xFB, 0xFD)
    style = Paint.Style.FILL
  }
  private val loupeBorderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(235, 30, 150, 235)
    style = Paint.Style.STROKE
    strokeWidth = 3f
  }
  private val menuPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(225, 28, 28, 32)
    style = Paint.Style.FILL
  }
  private val menuDividerPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(60, 255, 255, 255)
    style = Paint.Style.FILL
  }
  private val menuTextPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.WHITE
    textSize = 36f
    textAlign = Paint.Align.CENTER
  }
  private val geometryBuffer = FloatArray(24)
  private val handlePath = Path()
  private val loupeClipPath = Path()
  private val reusableSelectionPath = Path()
  private val loupeRect = RectF()
  private val menuRect = RectF()
  private val gestureController = SelectionGestureController(
    coordinator = coordinator,
    layoutAuthority = shapedLayout,
    selectionStartProvider = selectionStartProvider,
    selectionEndProvider = selectionEndProvider,
    onSelectionChanged = onSelectionChanged,
    onOverlaySynced = { invalidate() },
  )
  private var hasVisibleMenu: Boolean = false
  private var menuHasPaste: Boolean = false

  init {
    setWillNotDraw(false)
    isClickable = false
    isFocusable = false
  }

  fun refreshPasteState() {
    menuHasPaste = canPaste()
  }

  override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
    super.onWindowFocusChanged(hasWindowFocus)
    if (hasWindowFocus) {
      refreshPasteState()
      invalidate()
    }
  }

  fun syncFromShapedLayout(
    text: String,
    selStart: Int,
    selEnd: Int,
    viewportWidthPx: Int,
    density: Float,
  ) {
    val lo = selStart.coerceIn(0, text.length)
    val hi = selEnd.coerceIn(lo, text.length)
    menuHasPaste = if (lo < hi) canPaste() else false
    gestureController.syncSelectionFromLayout(text, lo, hi, viewportWidthPx, density)
  }

  override fun onTouchEvent(event: MotionEvent): Boolean {
    if (isOverlaySuppressed()) return false
    val viewportW = if (width > 0) width else resources.displayMetrics.widthPixels
    val density = resources.displayMetrics.density
    when (event.actionMasked) {
      MotionEvent.ACTION_DOWN -> {
        val hit = gestureController.onDown(event.x, event.y, density)
        if (hit != 0) {
          invalidate()
          return true
        }
        if (hasVisibleMenu && menuRect.contains(event.x, event.y)) {
          return true
        }
        return false
      }
      MotionEvent.ACTION_MOVE -> {
        if (!gestureController.draggingHandle) return false
        gestureController.onMove(event.x, event.y)
        invalidate()
        return true
      }
      MotionEvent.ACTION_UP -> {
        if (gestureController.draggingHandle) {
          refreshPasteState()
          gestureController.onUp(viewportW, density)
          invalidate()
          return true
        }
        if (hasVisibleMenu && menuRect.contains(event.x, event.y)) {
          if (menuHasPaste) {
            val third = menuRect.width() / 3f
            when {
              event.x < menuRect.left + third -> onActionCopy()
              event.x < menuRect.left + third * 2f -> onActionCut()
              else -> onActionPaste()
            }
          } else {
            if (event.x < menuRect.centerX()) {
              onActionCopy()
            } else {
              onActionCut()
            }
          }
          refreshPasteState()
          invalidate()
          return true
        }
        return false
      }
      MotionEvent.ACTION_CANCEL -> {
        if (!gestureController.draggingHandle) return false
        refreshPasteState()
        gestureController.onCancel(viewportW, density)
        invalidate()
        return true
      }
      else -> return false
    }
  }

  override fun onDraw(canvas: Canvas) {
    super.onDraw(canvas)
    if (isOverlaySuppressed()) {
      hasVisibleMenu = false
      return
    }
    val g = geometryBuffer
    if (!coordinator.fillOverlayGeometry(g) || g[0] < 0.5f) {
      hasVisibleMenu = false
      return
    }
    if (g[2] >= 0.5f) {
      drawTeardropHandle(canvas, g[3], g[4], g[5], g[6], g[7], leanLeft = g[5] < g[3])
    }
    if (g[8] >= 0.5f) {
      drawTeardropHandle(canvas, g[9], g[10], g[11], g[12], g[13], leanLeft = g[11] < g[9])
    }
    if (g[14] >= 0.5f) {
      val ax = g[15]
      val ay = g[16]
      val lx = g[17]
      val ly = g[18]
      val density = resources.displayMetrics.density
      val loupeW = 100f * density
      val loupeH = 48f * density
      loupeRect.set(lx - loupeW * 0.5f, ly - loupeH * 0.5f, lx + loupeW * 0.5f, ly + loupeH * 0.5f)
      loupeClipPath.reset()
      loupeClipPath.addRoundRect(loupeRect, loupeH * 0.5f, loupeH * 0.5f, Path.Direction.CW)
      val layout = shapedLayout.cachedLayout
      canvas.save()
      canvas.clipPath(loupeClipPath)
      canvas.drawRect(loupeRect, loupeBgPaint)
      if (layout != null && shapedLayout.cachedText.isNotEmpty()) {
        val selStart = selectionStartProvider()
        val selEnd = selectionEndProvider()
        val halfCaretH = (shapedLayout.textPaint.textSize * 0.65f).coerceAtLeast(12f)
        canvas.scale(1.5f, 1.5f, lx, ly)
        canvas.save()
        canvas.translate(lx - ax + shapedLayout.paddingLeftPx, ly - ay + shapedLayout.paddingTopPx)
        if (shapedLayout.fillSelectionPath(selStart, selEnd, reusableSelectionPath)) {
          canvas.drawPath(reusableSelectionPath, selectionHighlightPaint)
        }
        layout.draw(canvas)
        canvas.restore()
        // Focus caret bar vertically centered on the dragged line midpoint (lx, ly).
        canvas.drawRect(lx - 1.5f, ly - halfCaretH, lx + 1.5f, ly + halfCaretH, handlePaint)
      }
      canvas.restore()
      canvas.drawPath(loupeClipPath, loupeBorderPaint)
    }
    if (g[19] >= 0.5f) {
      val mx = g[20]
      val my = g[21]
      val mw = g[22]
      val mh = g[23]
      val density = resources.displayMetrics.density
      val marginX = 12f * density
      val actualW = if (menuHasPaste) mw * 1.38f else mw
      val maxLeft = (width - marginX - actualW).coerceAtLeast(0f)
      val minLeft = marginX.coerceAtMost(maxLeft)
      val actualX = (mx + (mw - actualW) * 0.5f).coerceIn(minLeft, maxLeft)
      menuRect.set(actualX, my, actualX + actualW, my + mh)
      hasVisibleMenu = true
      canvas.drawRoundRect(menuRect, mh * 0.5f, mh * 0.5f, menuPaint)
      val baselineY = menuRect.centerY() + menuTextPaint.textSize * 0.35f
      if (menuHasPaste) {
        val third = actualW / 3f
        val d1 = actualX + third
        val d2 = actualX + third * 2f
        canvas.drawRect(d1 - 1f, my + mh * 0.22f, d1 + 1f, my + mh * 0.78f, menuDividerPaint)
        canvas.drawRect(d2 - 1f, my + mh * 0.22f, d2 + 1f, my + mh * 0.78f, menuDividerPaint)
        canvas.drawText("Copy", actualX + third * 0.5f, baselineY, menuTextPaint)
        canvas.drawText("Cut", actualX + third * 1.5f, baselineY, menuTextPaint)
        canvas.drawText("Paste", actualX + third * 2.5f, baselineY, menuTextPaint)
      } else {
        val dividerX = actualX + actualW * 0.5f
        canvas.drawRect(dividerX - 1f, my + mh * 0.22f, dividerX + 1f, my + mh * 0.78f, menuDividerPaint)
        canvas.drawText("Copy", actualX + actualW * 0.25f, baselineY, menuTextPaint)
        canvas.drawText("Cut", actualX + actualW * 0.75f, baselineY, menuTextPaint)
      }
    } else {
      hasVisibleMenu = false
    }
  }

  private fun drawTeardropHandle(
    canvas: Canvas,
    tipX: Float,
    tipY: Float,
    centerX: Float,
    centerY: Float,
    radius: Float,
    leanLeft: Boolean,
  ) {
    // Draw vertical selection stem above the tip + teardrop bulb curving into tip.
    val stemHeight = radius * 1.4f
    canvas.drawRect(tipX - 2f, tipY - stemHeight, tipX + 2f, tipY, handlePaint)
    handlePath.reset()
    handlePath.moveTo(tipX, tipY)
    if (leanLeft) {
      handlePath.quadTo(tipX, centerY - radius * 0.4f, centerX + radius, centerY)
    } else {
      handlePath.quadTo(tipX, centerY - radius * 0.4f, centerX - radius, centerY)
    }
    handlePath.addCircle(centerX, centerY, radius, Path.Direction.CW)
    canvas.drawPath(handlePath, handlePaint)
  }
}

private const val NO_SELECTION_POINTER = -1

/** Owns the endpoint geometry and the pointer that drags a handle. */
internal class DocumentSelectionHandles {
  class Endpoint {
    var visible = false
      private set
    var x = 0f
      private set
    var tipY = 0f
      private set
    var lineCenterY = 0f
      private set
    var centerX = 0f
      private set

    fun update(buf: FloatArray, index: Int, start: Boolean, density: Float,
               width: Float, top: Float, bottom: Float, radius: Float): Boolean {
      val x = buf[index + 1] * density
      val lineTop = buf[index + 2] * density
      val lineHeight = buf[index + 3] * density
      val tipY = lineTop + lineHeight
      val lineCenterY = lineTop + lineHeight * 0.5f
      val rtl = buf[index + 4] >= 0.5f
      val centerX = x + if (start != rtl) -radius else radius
      val visible = buf[index] >= 0.5f && x in 0f..width &&
        lineHeight > 0f && tipY >= top && tipY < bottom
      val changed = this.visible != visible || (visible &&
        (this.x != x || this.tipY != tipY || this.lineCenterY != lineCenterY || this.centerX != centerX))
      this.visible = visible
      this.x = x
      this.tipY = tipY
      this.lineCenterY = lineCenterY
      this.centerX = centerX
      return changed
    }

    fun hide() {
      visible = false
    }

    fun distanceSquared(px: Float, py: Float, radius: Float): Float {
      if (!visible || py < lineCenterY) return Float.POSITIVE_INFINITY
      val dx = px - centerX
      val dy = py - (tipY + radius)
      return dx * dx + dy * dy
    }
  }

  val start = Endpoint()
  val end = Endpoint()
  var radius = 0f
    private set
  var top = 0f
    private set
  var bottom = 0f
    private set
  var pointerId = NO_SELECTION_POINTER
    private set
  private var density = 1f
  private var grabDx = 0f
  private var grabDy = 0f

  fun update(buf: FloatArray, density: Float, width: Float, height: Float): Boolean {
    if (buf[1] >= 0.5f || (buf[19] >= 0.5f && pointerId == NO_SELECTION_POINTER)) {
      return clear()
    }
    val radius = 6f * density
    val top = (buf[20] * density).coerceIn(0f, height)
    val bottom = (buf[21] * density).coerceIn(top, height)
    val clipChanged = this.top != top || this.bottom != bottom || this.radius != radius
    this.density = density
    this.radius = radius
    this.top = top
    this.bottom = bottom
    val startChanged = start.update(buf, 3, true, density, width, top, bottom, radius)
    val endChanged = end.update(buf, 8, false, density, width, top, bottom, radius)
    return clipChanged || startChanged || endChanged
  }

  fun clear(): Boolean {
    val wasVisible = start.visible || end.visible
    start.hide()
    end.hide()
    return wasVisible
  }

  fun beginDrag(id: Int, endpoint: Endpoint, x: Float, y: Float) {
    pointerId = id
    grabDx = endpoint.x - x
    grabDy = endpoint.lineCenterY - y
  }

  fun moveDrag(id: Int, x: Float, y: Float, width: Float, move: (Float, Float) -> Unit): Boolean {
    if (pointerId == NO_SELECTION_POINTER || id != pointerId) return false
    move((x + grabDx).coerceIn(0f, width), (y + grabDy).coerceIn(top, bottom))
    return true
  }

  fun finishDrag(): Boolean {
    if (pointerId == NO_SELECTION_POINTER) return false
    pointerId = NO_SELECTION_POINTER
    return true
  }

  fun hit(x: Float, y: Float): Int {
    if (y < top || y >= bottom) return 0
    val startDistance = start.distanceSquared(x, y, radius)
    val endDistance = end.distanceSquared(x, y, radius)
    val limit = 22f * density
    return when {
      startDistance <= limit * limit && startDistance <= endDistance -> 1
      endDistance <= limit * limit -> 2
      else -> 0
    }
  }
}

/** Displays the native selection handles and the system magnifier over the editor surface. */
internal class DocumentSelectionHandleView(
  context: Context,
  private val targetSurfaceView: View,
  private val handleProvider: () -> Long,
  private val isSuppressed: () -> Boolean,
  private val onSelectionMutated: () -> Unit,
  private val onDragStarted: () -> Unit,
) : View(context) {
  private val handlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.argb(240, 30, 150, 235)
    style = Paint.Style.FILL
  }
  private val handlePath = Path()
  private val handles = DocumentSelectionHandles()
  private var magnifier: Magnifier? = null

  init {
    setWillNotDraw(false)
    isClickable = false
    isFocusable = false
  }

  fun updateFromDocumentBuffer(buf: FloatArray, density: Float) {
    if (isSuppressed() || buf.size < 22 || buf[0] < 0.5f) {
      clear()
      return
    }
    if (handles.update(buf, density, width.toFloat(), height.toFloat())) invalidate()
  }

  fun clear() {
    finishDrag(cancelled = true)
    if (handles.clear()) invalidate()
  }

  override fun onDetachedFromWindow() {
    clear()
    super.onDetachedFromWindow()
  }

  private fun finishDrag(cancelled: Boolean) {
    if (!handles.finishDrag()) return
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) magnifier?.dismiss()
    val handle = handleProvider()
    if (handle != 0L) {
      if (cancelled) NativeBridge.nativeDocSelectionCancelDrag(handle)
      else NativeBridge.nativeDocSelectionEndDrag(handle)
    }
  }

  @Suppress("DEPRECATION")
  private fun showMagnifier(xPx: Float, yPx: Float) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      val mag = magnifier ?: Magnifier.Builder(targetSurfaceView).build().also { magnifier = it }
      mag.show(xPx, yPx)
    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      val mag = magnifier ?: Magnifier(targetSurfaceView).also { magnifier = it }
      mag.show(xPx, yPx)
    }
  }

  override fun onTouchEvent(event: MotionEvent): Boolean {
    val handle = handleProvider()
    if (isSuppressed() || handle == 0L) {
      clear()
      return false
    }
    if (event.actionMasked == MotionEvent.ACTION_DOWN) {
      val hit = handles.hit(event.x, event.y)
      if (hit == 0 || !NativeBridge.nativeDocSelectionBeginDrag(handle, hit)) return false
      val endpoint = if (hit == 1) handles.start else handles.end
      handles.beginDrag(event.getPointerId(0), endpoint, event.x, event.y)
      showMagnifier(endpoint.x, endpoint.lineCenterY)
      onDragStarted()
      onSelectionMutated()
      return true
    }
    val pointerId = handles.pointerId
    if (pointerId == NO_SELECTION_POINTER) return false
    when (event.actionMasked) {
      MotionEvent.ACTION_MOVE -> {
        val index = event.findPointerIndex(pointerId)
        if (index < 0) {
          finishDrag(cancelled = true)
        } else {
          val density = resources.displayMetrics.density
          handles.moveDrag(event.getPointerId(index), event.getX(index), event.getY(index), width.toFloat()) { x, y ->
            NativeBridge.nativeDocSelectionUpdateDrag(handle, x / density, y / density)
            showMagnifier(x, y)
          }
        }
        onSelectionMutated()
      }
      MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
        if (event.getPointerId(event.actionIndex) == pointerId) {
          finishDrag(cancelled = false)
          onSelectionMutated()
        }
      }
      MotionEvent.ACTION_CANCEL -> {
        finishDrag(cancelled = true)
        onSelectionMutated()
      }
    }
    return true
  }

  override fun onDraw(canvas: Canvas) {
    super.onDraw(canvas)
    if (isSuppressed() || (!handles.start.visible && !handles.end.visible)) return
    val saved = canvas.save()
    canvas.clipRect(0f, handles.top, width.toFloat(), handles.bottom)
    drawHandle(canvas, handles.start)
    drawHandle(canvas, handles.end)
    canvas.restoreToCount(saved)
  }

  private fun drawHandle(canvas: Canvas, endpoint: DocumentSelectionHandles.Endpoint) {
    if (!endpoint.visible) return
    val radius = handles.radius
    val centerY = endpoint.tipY + radius
    val halfStem = radius / 6f
    handlePath.reset()
    handlePath.addRect(
      endpoint.x - halfStem, endpoint.lineCenterY, endpoint.x + halfStem,
      endpoint.tipY, Path.Direction.CW,
    )
    handlePath.moveTo(endpoint.x, endpoint.tipY)
    handlePath.lineTo(endpoint.centerX, endpoint.tipY)
    handlePath.lineTo(endpoint.x, centerY)
    handlePath.close()
    handlePath.addCircle(
      endpoint.centerX, centerY, radius,
      if (endpoint.centerX < endpoint.x) Path.Direction.CCW else Path.Direction.CW,
    )
    canvas.drawPath(handlePath, handlePaint)
  }
}

data class VirtualAutofillNode(
  val autofillId: Int,
  val kindCode: Int,
  val hint: String,
  val left: Int,
  val top: Int,
  val right: Int,
  val bottom: Int,
  val masked: Boolean,
  val valueLen: Int,
)

interface AutofillPlatformBackend {
  fun notifyViewEntered(autofillId: Int, left: Int, top: Int, right: Int, bottom: Int)
  fun notifyViewExited(autofillId: Int)
  fun notifyValueChanged(autofillId: Int, text: String)
  fun commit()
  fun cancel()
}

@TargetApi(Build.VERSION_CODES.O)
class SystemAutofillPlatformBackend(
  private val hostView: View,
  private val manager: AutofillManager,
) : AutofillPlatformBackend {
  override fun notifyViewEntered(autofillId: Int, left: Int, top: Int, right: Int, bottom: Int) {
    manager.notifyViewEntered(hostView, autofillId, Rect(left, top, right, bottom))
  }

  override fun notifyViewExited(autofillId: Int) {
    manager.notifyViewExited(hostView, autofillId)
  }

  override fun notifyValueChanged(autofillId: Int, text: String) {
    manager.notifyValueChanged(hostView, autofillId, AutofillValue.forText(text))
  }

  override fun commit() {
    manager.commit()
  }

  override fun cancel() {
    manager.cancel()
  }
}

/**
 * API 26+ `AutofillManager` virtual view structure controller.
 * Safely degrades to a no-op on API 24 and 25 without touching API 26 classes.
 */
class AndroidAutofillController(
  private val sdkInt: Int,
  private val handleProvider: () -> Long,
  private val backend: AutofillPlatformBackend? = null,
  private val onMutated: () -> Unit = {},
  private val onValueCommitted: (Int, String) -> Unit = { _, _ -> },
  private val onFocusedFieldTextSync: (Int, String) -> Unit = { _, _ -> },
) {
  private val nodes = linkedMapOf<Int, VirtualAutofillNode>()
  private var focusedId: Int? = null

  val isEnabled: Boolean
    get() = sdkInt >= Build.VERSION_CODES.O && NativeBridge.nativeShouldExposeAutofill(sdkInt)

  fun focusedFieldId(): Int? = if (isEnabled) focusedId else null

  fun isFocusedFieldMasked(): Boolean {
    val id = focusedFieldId() ?: return false
    return nodes[id]?.masked == true
  }

  fun readFormValues(): Map<String, String> {
    if (!isEnabled) return emptyMap()
    val handle = handleProvider()
    if (handle == 0L) return emptyMap()
    val out = linkedMapOf<String, String>()
    NativeBridge.nativeGetAutofillValueByKind(handle, 0)?.let { out["username"] = it }
    NativeBridge.nativeGetAutofillValueByKind(handle, 1)?.let { out["email"] = it }
    NativeBridge.nativeGetAutofillValueByKind(handle, 2)?.let { out["password"] = it }
    NativeBridge.nativeGetAutofillValueByKind(handle, 3)?.let { out["otp"] = it }
    return out
  }

  private var inputFocusGeneration: Long = 0L
  var onFocusGenerationChanged: () -> Unit = {}

  fun currentFocusGeneration(): Long = inputFocusGeneration

  private fun bumpFocusGeneration() {
    inputFocusGeneration += 1L
    onFocusGenerationChanged()
  }

  fun onFocusedTextEdited(text: String): Boolean {
    val active = focusedId ?: return false
    return updateFieldText(active, text)
  }

  init {
    val handle = handleProvider()
    if (handle != 0L) {
      NativeBridge.nativeConfigureAutofillSdk(handle, sdkInt)
    }
  }

  fun registerField(
    autofillId: Int,
    kindCode: Int,
    left: Int,
    top: Int,
    right: Int,
    bottom: Int,
    masked: Boolean,
    valueLen: Int = 0,
  ): Boolean {
    if (!isEnabled) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    val ok = NativeBridge.nativeUpsertAutofillField(
      handle,
      autofillId,
      kindCode,
      left,
      top,
      right,
      bottom,
      masked,
      valueLen,
    )
    if (ok) {
      val hint = when (kindCode) {
        0 -> View.AUTOFILL_HINT_USERNAME
        1 -> View.AUTOFILL_HINT_EMAIL_ADDRESS
        2 -> View.AUTOFILL_HINT_PASSWORD
        else -> "smsOTPCode"
      }
      nodes[autofillId] = VirtualAutofillNode(
        autofillId = autofillId,
        kindCode = kindCode,
        hint = hint,
        left = minOf(left, right),
        top = minOf(top, bottom),
        right = maxOf(left, right),
        bottom = maxOf(top, bottom),
        masked = masked,
        valueLen = valueLen.coerceAtLeast(0),
      )
    }
    return ok
  }

  fun updateFieldText(autofillId: Int, text: String): Boolean {
    if (!isEnabled) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    val ok = NativeBridge.nativeSetAutofillFieldText(handle, autofillId, text)
    if (ok) {
      val existing = nodes[autofillId]
      if (existing != null) {
        nodes[autofillId] = existing.copy(valueLen = text.length)
      }
      backend?.notifyValueChanged(autofillId, text)
    }
    return ok
  }

  fun resolveVirtualFieldValueForStructure(autofillId: Int): String? {
    if (!isEnabled) return null
    val handle = handleProvider()
    if (handle == 0L) return null
    return NativeBridge.nativeGetAutofillValue(handle, autofillId)?.takeIf { it.isNotEmpty() }
  }

  fun onFieldFocusChanged(nextAutofillId: Int?) {
    if (!isEnabled) return
    val handle = handleProvider()
    if (handle == 0L) return
    val validNext = if (nextAutofillId != null && nodes.containsKey(nextAutofillId)) {
      nextAutofillId
    } else {
      null
    }
    if (focusedId == validNext) return
    val prev = focusedId
    focusedId = validNext
    bumpFocusGeneration()
    NativeBridge.nativeFocusAutofillField(handle, validNext ?: 0)
    if (prev != null) {
      backend?.notifyViewExited(prev)
    }
    if (validNext != null) {
      val node = nodes[validNext]
      if (node != null) {
        backend?.notifyViewEntered(node.autofillId, node.left, node.top, node.right, node.bottom)
      }
      onFocusedFieldTextSync(validNext, resolveVirtualFieldValueForStructure(validNext) ?: "")
    }
  }

  fun virtualNodesSnapshot(): List<VirtualAutofillNode> =
    if (!isEnabled) emptyList() else nodes.values.toList()

  @TargetApi(Build.VERSION_CODES.O)
  fun populateVirtualStructure(structure: ViewStructure) {
    if (!isEnabled || nodes.isEmpty()) return
    val parentId = structure.autofillId ?: return
    val ordered = nodes.values.toList()
    val baseIndex = structure.addChildCount(ordered.size)
    ordered.forEachIndexed { offset, node ->
      val child = structure.newChild(baseIndex + offset)
      child.setAutofillId(parentId, node.autofillId)
      child.setAutofillType(View.AUTOFILL_TYPE_TEXT)
      child.setAutofillHints(arrayOf(node.hint))
      child.setInputType(
        when (node.kindCode) {
          1 -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
          2 -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
          3 -> InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_NORMAL
          else -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_NORMAL
        },
      )
      child.setDimens(
        node.left,
        node.top,
        0,
        0,
        (node.right - node.left).coerceAtLeast(0),
        (node.bottom - node.top).coerceAtLeast(0),
      )
      val realText = resolveVirtualFieldValueForStructure(node.autofillId)
      if (!realText.isNullOrEmpty()) {
        child.setAutofillValue(AutofillValue.forText(realText))
      }
    }
  }

  fun onAutofillValues(values: Map<Int, String>): Int {
    if (!isEnabled) return 0
    val handle = handleProvider()
    if (handle == 0L) return 0
    var applied = 0
    val activeFocus = focusedId
    for ((id, text) in values) {
      if (NativeBridge.nativeApplyAutofillValue(handle, id, text)) {
        applied += 1
        val existing = nodes[id]
        if (existing != null) {
          nodes[id] = existing.copy(valueLen = text.length)
        }
        if (activeFocus != null && id == activeFocus) {
          onValueCommitted(id, text)
        }
        backend?.notifyValueChanged(id, text)
      }
    }
    if (applied > 0) onMutated()
    return applied
  }

  @TargetApi(Build.VERSION_CODES.O)
  fun onAutofillSparseArray(values: SparseArray<AutofillValue>): Int {
    if (!isEnabled) return 0
    val map = linkedMapOf<Int, String>()
    for (idx in 0 until values.size()) {
      val id = values.keyAt(idx)
      val value = values.valueAt(idx)
      if (value != null && value.isText) {
        map[id] = value.textValue.toString()
      }
    }
    return onAutofillValues(map)
  }

  fun commit(): Boolean {
    if (!isEnabled) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    focusedId = null
    bumpFocusGeneration()
    val ok = NativeBridge.nativeCommitAutofill(handle)
    if (ok) backend?.commit()
    return ok
  }

  fun cancel(): Boolean {
    if (!isEnabled) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    focusedId = null
    bumpFocusGeneration()
    val ok = NativeBridge.nativeCancelAutofill(handle)
    if (ok) backend?.cancel()
    return ok
  }

  fun clearFields() {
    nodes.clear()
    focusedId = null
    bumpFocusGeneration()
    val handle = handleProvider()
    if (handle != 0L) {
      NativeBridge.nativeClearAutofillFields(handle)
    }
  }

  fun virtualStructureJson(): String {
    val handle = handleProvider()
    return if (handle == 0L) "{}" else NativeBridge.nativeGetAutofillStructureJson(handle)
  }
}

/**
 * Four-phase predictive back (API 34+) and legacy single-commit (API 24-33)
 * dispatcher backed by Rust `back_stack_depth`, with re-entrancy protection
 * and full support for standalone API 34+ button/key `onBackInvoked()` calls.
 */
class AndroidBackDispatcher(
  private val sdkInt: Int,
  private val handleProvider: () -> Long,
  private val onMutated: () -> Unit = {},
  private val onDestinationChanged: (String?) -> Unit = {},
  private val onSystemExit: () -> Unit = {},
) {
  val dispatchMode: Int = NativeBridge.nativeBackDispatchMode(sdkInt)
  private var gestureActive: Boolean = false
  private var inDispatch: Boolean = false

  fun pushDestination(route: String): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    val ok = NativeBridge.nativePushDestination(handle, route)
    if (ok) {
      onDestinationChanged(currentDestination())
      onMutated()
    }
    return ok
  }

  fun navigateTo(destination: String): Boolean = pushDestination(destination)

  fun openDocument(docId: String): Boolean {
    val clean = docId.trim().removePrefix("/")
    if (clean.isEmpty()) return false
    val route = if (clean.startsWith("doc/")) clean else "doc/$clean"
    return pushDestination(route)
  }

  fun currentDestination(): String? {
    val handle = handleProvider()
    return if (handle == 0L) null else NativeBridge.nativeGetCurrentDestination(handle)
  }

  fun onBackStarted(progress: Float = 0f): Boolean {
    if (dispatchMode < 2) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    val ok = NativeBridge.nativeOnBackGesturePhase(handle, 0, progress)
    if (ok) {
      gestureActive = true
      onMutated()
    }
    return ok
  }

  fun onBackProgressed(progress: Float): Boolean {
    if (dispatchMode < 2 || !gestureActive) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    val ok = NativeBridge.nativeOnBackGesturePhase(handle, 1, progress)
    if (ok) onMutated()
    return ok
  }

  fun onBackCancelled(): Boolean {
    if (dispatchMode < 2 || !gestureActive) return false
    val handle = handleProvider()
    if (handle == 0L) return false
    gestureActive = false
    val ok = NativeBridge.nativeOnBackGesturePhase(handle, 2, 0f)
    if (ok) onMutated()
    return ok
  }

  fun onBackInvoked(): Boolean {
    if (inDispatch) return false
    inDispatch = true
    try {
      gestureActive = false
      val handle = handleProvider()
      val consumed = handle != 0L && NativeBridge.nativeOnBackGesturePhase(handle, 3, 1f)
      if (consumed) {
        onDestinationChanged(currentDestination())
        onMutated()
      } else {
        onSystemExit()
      }
      return consumed
    } finally {
      inDispatch = false
    }
  }

  fun onLegacyBackPressed(invokeSystemExit: Boolean = true): Boolean {
    if (inDispatch) return false
    inDispatch = true
    try {
      gestureActive = false
      val handle = handleProvider()
      val consumed = handle != 0L && NativeBridge.nativeOnBackGesturePhase(handle, 3, 1f)
      if (consumed) {
        onDestinationChanged(currentDestination())
        onMutated()
      } else if (invokeSystemExit) {
        onSystemExit()
      }
      return consumed
    } finally {
      inDispatch = false
    }
  }
}

interface PdfPageBackend : AutoCloseable {
  fun pageCount(): Int
  fun renderPageArgb(pageIndex: Int, widthPx: Int, heightPx: Int): IntArray
}

data class RenderedPdfPage(
  val cacheKey: String,
  val pageIndex: Int,
  val widthPx: Int,
  val heightPx: Int,
  val rgbaBytes: ByteArray,
)

class SystemPdfRendererBackend(
  private val descriptor: ParcelFileDescriptor,
) : PdfPageBackend {
  private val renderer = PdfRenderer(descriptor)

  override fun pageCount(): Int = renderer.pageCount

  override fun renderPageArgb(pageIndex: Int, widthPx: Int, heightPx: Int): IntArray {
    renderer.openPage(pageIndex).use { page ->
      val bitmap = Bitmap.createBitmap(widthPx, heightPx, Bitmap.Config.ARGB_8888)
      try {
        Canvas(bitmap).drawColor(Color.WHITE)
        page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
        val pixels = IntArray(widthPx * heightPx)
        bitmap.getPixels(pixels, 0, widthPx, 0, 0, widthPx, heightPx)
        return pixels
      } finally {
        bitmap.recycle()
      }
    }
  }

  override fun close() {
    renderer.close()
    descriptor.close()
  }
}

/**
 * In-place Android `PdfRenderer` page renderer with Rust OOM/bounds validation
 * and deterministic `ARGB_8888 -> RGBA8` conversion.
 */
class AndroidPdfPageRenderer(
  private val docId: String,
  private val backend: PdfPageBackend,
) : AutoCloseable {
  fun renderPageRgba(
    pageIndex: Int,
    widthPx: Int,
    heightPx: Int,
    dpiBucket: Int = 160,
  ): RenderedPdfPage? {
    if (!NativeBridge.nativeValidatePdfPageRequest(pageIndex, backend.pageCount(), widthPx, heightPx)) {
      return null
    }
    val argb = backend.renderPageArgb(pageIndex, widthPx, heightPx)
    val rgba = NativeBridge.nativePdfConvertArgbToRgba(argb, widthPx, heightPx) ?: return null
    val safeDpi = dpiBucket.coerceAtLeast(72)
    val key = NativeBridge.nativePdfPageCacheKey(docId, pageIndex, widthPx, heightPx, safeDpi)
    return RenderedPdfPage(
      cacheKey = key,
      pageIndex = pageIndex,
      widthPx = widthPx,
      heightPx = heightPx,
      rgbaBytes = rgba,
    )
  }

  override fun close() {
    backend.close()
  }
}

internal class AffineSurfaceView(
  context: Context,
  private val handleProvider: () -> Long,
  private val onMutated: () -> Unit = {},
  private val onTextEdited: (String) -> Unit = {},
  private val onContextMenuAction: (Int) -> Boolean = { false },
  private val autofillProvider: () -> AndroidAutofillController? = { null },
  private val onTouchDispatched: () -> Unit = {},
  private val onCursorUpdatesRequested: (Int) -> Unit = {},
) : SurfaceView(context) {
  init {
    isFocusable = true
    isFocusableInTouchMode = true
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      markImportantForAutofillApi26()
    }
  }

  @TargetApi(Build.VERSION_CODES.O)
  private fun markImportantForAutofillApi26() {
    importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_YES
  }

  private var touchDownX = 0f
  private var touchDownY = 0f
  private var touchMovedBeyondSlop = false

  /**
   * Shell controls, published to TalkBack and UI Automator as virtual views. Events go out only
   * while an accessibility service runs: `requestSendAccessibilityEvent` throws once the last
   * service stops, which is when the system clears the accessibility focus.
   */
  private val accessibilityViews = ShellAccessibilityViews(
    accessibilityEnabled = {
      context.getSystemService(AccessibilityManager::class.java)?.isEnabled == true
    },
    sendEvent = ::sendVirtualViewEvent,
    readPublishCount = NativeBridge::nativeShellAccessibilityPublishCount,
    readJson = NativeBridge::nativeShellAccessibilityJson,
  )

  private val accessibilityContentThrottle = ShellAccessibilityContentThrottle(
    emitContentChanged = {
      accessibilityViews.announce(
        AccessibilityNodeProvider.HOST_VIEW_ID, AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED,
      )
    },
  )

  private val shellAccessibilityProvider = object : AccessibilityNodeProvider() {
    override fun createAccessibilityNodeInfo(virtualViewId: Int): AccessibilityNodeInfo? {
      val host = this@AffineSurfaceView
      if (virtualViewId == HOST_VIEW_ID) {
        val info = AccessibilityNodeInfo.obtain(host)
        onInitializeAccessibilityNodeInfo(info)
        accessibilityViews.refresh(handleProvider())
        accessibilityViews.virtualIds().forEach { info.addChild(host, it) }
        return info
      }
      val node = accessibilityViews.node(virtualViewId) ?: return null
      val info = AccessibilityNodeInfo.obtain(host, virtualViewId)
      val density = resources.displayMetrics.density.coerceAtLeast(1f)
      val local = Rect(
        (node.x * density).toInt(),
        (node.y * density).toInt(),
        ((node.x + node.width) * density).toInt(),
        ((node.y + node.height) * density).toInt(),
      )
      val origin = IntArray(2)
      getLocationOnScreen(origin)
      @Suppress("DEPRECATION")
      info.setBoundsInParent(local)
      info.setBoundsInScreen(Rect(local).apply { offset(origin[0], origin[1]) })
      info.setParent(host)
      info.packageName = context.packageName
      info.className = node.className
      val sdk = Build.VERSION.SDK_INT
      val speech = node.accessibilityText(sdk)
      info.text = speech.text
      info.contentDescription = speech.contentDescription
      info.isEditable = speech.isEditable
      if (sdk >= 26) {
        info.hintText = speech.hint
        info.isShowingHintText = speech.isShowingHintText
      }
      speech.stateDescription?.let { description ->
        if (sdk >= 30) {
          info.stateDescription = description
        } else {
          info.extras.putCharSequence(
            "androidx.view.accessibility.AccessibilityNodeInfoCompat.STATE_DESCRIPTION_KEY",
            description,
          )
        }
      }
      info.isEnabled = !node.disabled
      info.isSelected = node.selected
      node.checked?.let { checked ->
        info.isCheckable = true
        info.isChecked = checked
      }
      info.isVisibleToUser = true
      val focused = accessibilityViews.focusedVirtualId == virtualViewId
      info.isAccessibilityFocused = focused
      info.addAction(
        if (focused) {
          AccessibilityNodeInfo.AccessibilityAction.ACTION_CLEAR_ACCESSIBILITY_FOCUS
        } else {
          AccessibilityNodeInfo.AccessibilityAction.ACTION_ACCESSIBILITY_FOCUS
        },
      )
      if (node.clickable) {
        info.isClickable = true
        info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_CLICK)
      }
      return info
    }

    override fun findFocus(focus: Int): AccessibilityNodeInfo? {
      val focused = accessibilityViews.focusedVirtualId
      if (focus != AccessibilityNodeInfo.FOCUS_ACCESSIBILITY || focused == View.NO_ID) return null
      return createAccessibilityNodeInfo(focused)
    }

    override fun performAction(virtualViewId: Int, action: Int, arguments: Bundle?): Boolean {
      if (virtualViewId == HOST_VIEW_ID) {
        return performAccessibilityAction(action, arguments)
      }
      when (action) {
        AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS,
        AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS -> {
          val handled = accessibilityViews.performFocusAction(virtualViewId, action) { nodeId ->
            NativeBridge.nativeShellPerformAccessibilityAction(handleProvider(), nodeId, focus = true) != 0
          }
          if (!handled) return false
          invalidate()
          return true
        }
      }
      val node = accessibilityViews.node(virtualViewId) ?: return false
      val handle = handleProvider()
      if (handle == 0L || action != AccessibilityNodeInfo.ACTION_CLICK || !node.clickable) {
        return false
      }
      when (NativeBridge.nativeShellPerformAccessibilityAction(handle, node.id, focus = false)) {
        1 -> Unit
        -1 -> {
          val x = node.x + node.width / 2f
          val y = node.y + node.height / 2f
          val tapStartMs = SystemClock.uptimeMillis()
          NativeBridge.nativeOnTouchEvent(handle, ACCESSIBILITY_POINTER_ID, 0, x, y, tapStartMs)
          NativeBridge.nativeOnTouchEvent(handle, ACCESSIBILITY_POINTER_ID, 2, x, y, tapStartMs + 16L)
        }
        else -> return false
      }
      onTouchDispatched()
      accessibilityViews.announce(virtualViewId, AccessibilityEvent.TYPE_VIEW_CLICKED)
      return true
    }
  }

  private fun sendVirtualViewEvent(virtualViewId: Int, eventType: Int) {
    val parentView = parent ?: return
    @Suppress("DEPRECATION")
    val event = AccessibilityEvent.obtain(eventType)
    event.packageName = context.packageName
    if (eventType == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) {
      event.setSource(this)
      event.contentChangeTypes = AccessibilityEvent.CONTENT_CHANGE_TYPE_SUBTREE
    } else {
      event.setSource(this, virtualViewId)
    }
    parentView.requestSendAccessibilityEvent(this, event)
  }

  internal fun syncShellAccessibility() {
    val changed = accessibilityViews.refresh(handleProvider())
    accessibilityContentThrottle.onSync(changed)
  }

  internal fun cancelAccessibilitySync() {
    accessibilityContentThrottle.cancel()
  }

  override fun onDetachedFromWindow() {
    cancelAccessibilitySync()
    super.onDetachedFromWindow()
  }

  override fun getAccessibilityNodeProvider(): AccessibilityNodeProvider = shellAccessibilityProvider

  override fun onCheckIsTextEditor(): Boolean {
    if (autofillProvider()?.focusedFieldId() != null) return true
    val handle = handleProvider()
    return handle != 0L && NativeBridge.nativeWantsSoftwareKeyboard(handle)
  }

  override fun onTouchEvent(event: MotionEvent): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return super.onTouchEvent(event)
    val density = resources.displayMetrics.density.coerceAtLeast(1f)
    val slopPx = 10f * density
    when (event.actionMasked) {
      MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
        val idx = event.actionIndex
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
          touchDownX = event.getX(idx)
          touchDownY = event.getY(idx)
          touchMovedBeyondSlop = false
        }
        NativeBridge.nativeOnTouchEvent(
          handle,
          event.getPointerId(idx).toLong(),
          0,
          event.getX(idx) / density,
          event.getY(idx) / density,
          event.eventTime,
        )
      }
      MotionEvent.ACTION_MOVE -> {
        if (event.pointerCount > 0) {
          val dx = event.getX(0) - touchDownX
          val dy = event.getY(0) - touchDownY
          if (dx * dx + dy * dy > slopPx * slopPx) {
            touchMovedBeyondSlop = true
          }
        }
        // Forward historical touch samples before the current sample so inertial
        // fling velocity stays smooth on 60/120 Hz Android displays.
        for (h in 0 until event.historySize) {
          val historicalTimeMs = event.getHistoricalEventTime(h)
          for (idx in 0 until event.pointerCount) {
            NativeBridge.nativeOnTouchEvent(
              handle,
              event.getPointerId(idx).toLong(),
              1,
              event.getHistoricalX(idx, h) / density,
              event.getHistoricalY(idx, h) / density,
              historicalTimeMs,
            )
          }
        }
        for (idx in 0 until event.pointerCount) {
          NativeBridge.nativeOnTouchEvent(
            handle,
            event.getPointerId(idx).toLong(),
            1,
            event.getX(idx) / density,
            event.getY(idx) / density,
            event.eventTime,
          )
        }
      }
      MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
        val idx = event.actionIndex
        NativeBridge.nativeOnTouchEvent(
          handle,
          event.getPointerId(idx).toLong(),
          2,
          event.getX(idx) / density,
          event.getY(idx) / density,
          event.eventTime,
        )
        if (event.actionMasked == MotionEvent.ACTION_UP) {
          drainPendingOpenUrl(context, handle)
          val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
          val requestedKb = NativeBridge.nativeTakeSoftwareKeyboardRequest(handle)
          if (NativeBridge.nativeWantsSoftwareKeyboard(handle)) {
            if (requestedKb && !touchMovedBeyondSlop) {
              requestFocus()
              imm?.restartInput(this)
              imm?.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
            }
          } else {
            imm?.hideSoftInputFromWindow(windowToken, 0)
            imm?.restartInput(this)
          }
        }
      }
      MotionEvent.ACTION_CANCEL -> {
        for (idx in 0 until event.pointerCount) {
          NativeBridge.nativeOnTouchEvent(
            handle,
            event.getPointerId(idx).toLong(),
            3,
            event.getX(idx) / density,
            event.getY(idx) / density,
            event.eventTime,
          )
        }
      }
    }
    onTouchDispatched()
    return true
  }

  override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return super.onKeyDown(keyCode, event)
    val ime = AffineImeController(handleProvider, onMutated, onTextEdited)
    // Yield hardware keyboard navigation/edit keys while IME composition is active.
    if (ime.composingStart() >= 0) {
      return super.onKeyDown(keyCode, event)
    }
    val handled = ime.sendKeyEvent(
      keyCode = keyCode,
      shift = event.isShiftPressed,
      ctrl = event.isCtrlPressed,
      alt = event.isAltPressed,
    )
    drainPendingOpenUrl(context, handle)
    if (handled) {
      onTouchDispatched()
      return true
    }
    val ch = event.unicodeChar
    if (ch > 0 && !event.isCtrlPressed && !event.isMetaPressed && !event.isAltPressed) {
      if (ime.commitText(String(Character.toChars(ch)), 1)) {
        onTouchDispatched()
        return true
      }
    }
    return super.onKeyDown(keyCode, event)
  }

  override fun onGenericMotionEvent(event: MotionEvent): Boolean {
    val handle = handleProvider()
    if (handle != 0L && event.actionMasked == MotionEvent.ACTION_SCROLL) {
      val vScroll = event.getAxisValue(MotionEvent.AXIS_VSCROLL)
      val hScroll = event.getAxisValue(MotionEvent.AXIS_HSCROLL)
      val density = resources.displayMetrics.density.coerceAtLeast(1f)
      if (vScroll != 0f || hScroll != 0f) {
        val xDp = event.x / density
        val yDp = event.y / density
        NativeBridge.nativeOnScrollWheel(handle, xDp, yDp, -hScroll * 48f, vScroll * 48f)
        onTouchDispatched()
        return true
      }
    }
    return super.onGenericMotionEvent(event)
  }

  override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
    val af = autofillProvider()
    if (af != null && af.focusedFieldId() != null) {
      outAttrs.inputType = if (af.isFocusedFieldMasked()) {
        InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
      } else {
        InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
      }
      outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
      val current = af.focusedFieldId()?.let { af.resolveVirtualFieldValueForStructure(it) } ?: ""
      outAttrs.initialSelStart = current.length
      outAttrs.initialSelEnd = current.length
      return AutofillVirtualInputConnection(af, onMutated)
    }
    val handle = handleProvider()
    if (handle == 0L || !NativeBridge.nativeWantsSoftwareKeyboard(handle)) {
      outAttrs.inputType = InputType.TYPE_NULL
      outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
      return null
    }
    val boundGen = af?.currentFocusGeneration() ?: 0L
    return createInputConnection(
      handleProvider,
      outAttrs,
      onMutated,
      onTextEdited,
      onContextMenuAction,
      onCursorUpdatesRequested,
      isActiveSession = {
        val currentAf = autofillProvider()
        currentAf == null || (currentAf.focusedFieldId() == null && currentAf.currentFocusGeneration() == boundGen)
      },
    )
  }

  @TargetApi(Build.VERSION_CODES.O)
  override fun onProvideAutofillVirtualStructure(structure: ViewStructure, flags: Int) {
    super.onProvideAutofillVirtualStructure(structure, flags)
    autofillProvider()?.populateVirtualStructure(structure)
  }

  @TargetApi(Build.VERSION_CODES.O)
  override fun autofill(values: SparseArray<AutofillValue>) {
    autofillProvider()?.onAutofillSparseArray(values)
  }

  companion object {
    /** Pointer ID for touches that accessibility clicks send; it never collides with a finger. */
    private const val ACCESSIBILITY_POINTER_ID = 1_099_511_627_776L

    internal fun dispatchAutofillBatch(
      controller: AndroidAutofillController,
      values: Map<Int, String>,
    ): Int = controller.onAutofillValues(values)

    internal fun resolveDocumentInputType(wantsCodeInput: Boolean): Int =
      if (wantsCodeInput) {
        InputType.TYPE_CLASS_TEXT or
          InputType.TYPE_TEXT_FLAG_MULTI_LINE or
          InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
      } else {
        InputType.TYPE_CLASS_TEXT or
          InputType.TYPE_TEXT_FLAG_MULTI_LINE or
          InputType.TYPE_TEXT_FLAG_AUTO_CORRECT or
          InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
      }

    internal fun createInputConnection(
      handleProvider: () -> Long,
      outAttrs: EditorInfo? = null,
      onMutated: () -> Unit = {},
      onTextEdited: (String) -> Unit = {},
      onContextMenuAction: (Int) -> Boolean = { false },
      onCursorUpdatesRequested: (Int) -> Unit = {},
      isActiveSession: () -> Boolean = { true },
    ): InputConnection {
      val ime = AffineImeController(handleProvider, onMutated, onTextEdited)
      if (outAttrs != null) {
        val handle = handleProvider()
        val codeMode = handle != 0L && NativeBridge.nativeWantsCodeInput(handle)
        outAttrs.inputType = resolveDocumentInputType(codeMode)
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
        outAttrs.initialSelStart = ime.selectionStart()
        outAttrs.initialSelEnd = ime.selectionEnd()
      }
      return AffineInputConnection(ime, onContextMenuAction, onCursorUpdatesRequested, isActiveSession)
    }
  }
}

/**
 * Isolated virtual-form `InputConnection` used while an Autofill credential field holds focus.
 * Reads and writes solely through `AndroidAutofillController` and never invokes
 * `NativeBridge.nativeOnCommitText` or mutates the BlockSuite document buffer.
 */
class AutofillVirtualInputConnection(
  private val autofillController: AndroidAutofillController,
  private val onMutated: () -> Unit = {},
) : InputConnection {
  private val boundFieldId: Int = autofillController.focusedFieldId() ?: 0
  private val boundGeneration: Long = autofillController.currentFocusGeneration()
  private var composingRange: IntRange? = null

  private fun isBoundActive(): Boolean =
    boundFieldId != 0 &&
      autofillController.focusedFieldId() == boundFieldId &&
      autofillController.currentFocusGeneration() == boundGeneration

  private fun currentValue(): String =
    if (isBoundActive()) autofillController.resolveVirtualFieldValueForStructure(boundFieldId) ?: "" else ""

  private fun writeValue(next: String): Boolean {
    if (!isBoundActive()) {
      composingRange = null
      return false
    }
    val ok = autofillController.onFocusedTextEdited(next)
    if (ok) onMutated()
    return ok
  }

  private fun replaceComposingOrAppend(incoming: String, keepComposing: Boolean): Boolean {
    if (!isBoundActive()) {
      composingRange = null
      return false
    }
    val cur = currentValue()
    val range = composingRange
    val start: Int
    val next = if (range != null && range.first >= 0 && range.last + 1 <= cur.length && range.first <= range.last + 1) {
      start = range.first
      cur.substring(0, range.first) + incoming + cur.substring(range.last + 1)
    } else {
      start = cur.length
      cur + incoming
    }
    composingRange = if (keepComposing && incoming.isNotEmpty()) {
      start until (start + incoming.length)
    } else {
      null
    }
    return writeValue(next)
  }

  override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean =
    replaceComposingOrAppend(text?.toString() ?: "", keepComposing = false)

  override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean =
    replaceComposingOrAppend(text?.toString() ?: "", keepComposing = true)

  override fun finishComposingText(): Boolean {
    composingRange = null
    return isBoundActive()
  }

  override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
    composingRange = null
    if (!isBoundActive()) return false
    val cur = currentValue()
    val keep = (cur.length - beforeLength.coerceAtLeast(0)).coerceAtLeast(0)
    return writeValue(cur.substring(0, keep))
  }

  override fun getTextBeforeCursor(n: Int, flags: Int): CharSequence {
    val cur = currentValue()
    val start = (cur.length - n.coerceAtLeast(0)).coerceAtLeast(0)
    return cur.substring(start)
  }

  override fun getTextAfterCursor(n: Int, flags: Int): CharSequence = ""

  override fun getSelectedText(flags: Int): CharSequence? = null

  override fun getCursorCapsMode(reqModes: Int): Int = 0

  override fun getExtractedText(request: ExtractedTextRequest?, flags: Int): ExtractedText? = null

  override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
    deleteSurroundingText(beforeLength, afterLength)

  override fun setComposingRegion(start: Int, end: Int): Boolean {
    if (!isBoundActive()) {
      composingRange = null
      return false
    }
    val cur = currentValue()
    val lo = start.coerceIn(0, cur.length)
    val hi = end.coerceIn(lo, cur.length)
    composingRange = if (hi > lo) lo until hi else null
    return true
  }

  override fun commitCompletion(text: CompletionInfo?): Boolean = false

  override fun commitCorrection(correctionInfo: CorrectionInfo?): Boolean = false

  override fun setSelection(start: Int, end: Int): Boolean {
    composingRange = null
    return isBoundActive()
  }

  override fun performEditorAction(editorAction: Int): Boolean = false

  override fun performContextMenuAction(id: Int): Boolean = false

  override fun beginBatchEdit(): Boolean = true

  override fun endBatchEdit(): Boolean = true

  override fun sendKeyEvent(event: KeyEvent?): Boolean = false

  override fun clearMetaKeyStates(states: Int): Boolean = true

  override fun reportFullscreenMode(enabled: Boolean): Boolean = false

  override fun performPrivateCommand(action: String?, data: Bundle?): Boolean = false

  override fun requestCursorUpdates(cursorUpdateMode: Int): Boolean = false

  override fun getHandler(): Handler? = null

  override fun closeConnection() {
    composingRange = null
  }

  override fun commitContent(
    inputContentInfo: InputContentInfo,
    flags: Int,
    opts: Bundle?,
  ): Boolean = false
}

internal inline fun needsCloudRestore(
  type: String,
  json: String,
  extract: (String, String) -> String?,
): Boolean = when (type) {
  "account", "accessChanged" -> extract(json, "access") == "vault_locked"
  "error" -> extract(json, "command") == "restore"
  else -> false
}

class MainActivity : Activity(), SurfaceHolder.Callback, Choreographer.FrameCallback {
  companion object {
    private val bootstrapRetryExecutor = java.util.concurrent.Executors.newSingleThreadExecutor { runnable ->
      Thread(runnable, "affine-bootstrap-retry").apply { isDaemon = true }
    }
    private const val CUSTOM_TABS_SESSION_EXTRA = "android.support.customtabs.extra.SESSION"
    private const val CUSTOM_TABS_SHARE_STATE_EXTRA = "androidx.browser.customtabs.extra.SHARE_STATE"
  }
  private var nativeHandle: Long = 0L
  private var cloudBridge: CloudHostBridge? = null
  private val cloudNeedsRestore = java.util.concurrent.atomic.AtomicBoolean(false)
  private val pendingBrowserAuth = CustomTabAuthTracker()
  private lateinit var rootContainer: FrameLayout
  private lateinit var surfaceView: AffineSurfaceView
  private lateinit var documentHandleView: DocumentSelectionHandleView
  private lateinit var bootstrapCoordinator: AndroidBootstrapCoordinator
  private lateinit var shareIntentBridge: ShareIntentBridge
  private lateinit var backDispatcher: AndroidBackDispatcher
  private lateinit var imeController: AffineImeController
  private lateinit var clipboardAdapter: HostClipboard
  private val documentStore = HostDocumentStore()
  private lateinit var documentBufferController: HostDocumentBufferController
  private var autofillController: AndroidAutofillController? = null
  private var lastImeChangeSeq: Long = 0L
  private var lastImeTargetHash: Long = 0L
  private var clearColorArgb: Int = DEFAULT_SURFACE_CLEAR_COLOR_ARGB
  private val docSelectionBuf = FloatArray(24)
  private var floatingActionMode: ActionMode? = null
  private var lastMenuRequestSeq: Long = 0L
  private var pendingActionModeSeq: Long = 0L
  private var actionModeRetryScheduled: Boolean = false
  private var lastMenuWasCollapsed: Boolean = false
  private var lastCollapsedMenuOffset: Int = -1
  private var lastCollapsedMenuBlockHash: Long = 0L
  private var lastActionMask: Int = 0
  private var lastMenuLeftPx: Int = 0
  private var lastMenuTopPx: Int = 0
  private var lastMenuRightPx: Int = 0
  private var lastMenuBottomPx: Int = 0
  private var actionModeHiddenForMotion: Boolean = false
  private val bootstrap = ShellBootstrapState(maxAutoRetries = 3) { mainHandler.removeCallbacks(it) }
  val lastBootstrapOutcome: BootstrapOutcome?
    get() = bootstrap.outcome
  @Volatile
  var currentDestination: String = "workspace/home"
    private set
  private var frameLoopActive: Boolean = false
  private var frameCallbackPosted: Boolean = false
  private var surfaceReady: Boolean = false
  private var lastObservedPageReadonly: Boolean = false
  private var backCallback: OnBackInvokedCallback? = null
  private val mainHandler = Handler(Looper.getMainLooper())
  private var lastWantsKeyboard: Boolean = false
  private var lastWantsCodeInput: Boolean = false
  private var lastDarkTheme: Boolean? = null
  private val timerWakeRunnable: Runnable = Runnable {
    if (!frameLoopActive || !surfaceReady || nativeHandle == 0L) return@Runnable
    val nextDelayMs = NativeBridge.nativeNextTimerDelayMs(nativeHandle)
    if (NativeBridge.nativeHasPendingFrame(nativeHandle)) {
      scheduleFrameIfNeeded()
    } else if (nextDelayMs >= 0L) {
      mainHandler.postDelayed(timerWakeRunnable, nextDelayMs.coerceAtLeast(16L))
    }
  }

  private val floatingActionCallback: ActionMode.Callback2 = object : ActionMode.Callback2() {
    override fun onCreateActionMode(mode: ActionMode, menu: Menu): Boolean {
      populateSelectionMenu(menu)
      return menu.size() > 0
    }

    override fun onPrepareActionMode(mode: ActionMode, menu: Menu): Boolean {
      populateSelectionMenu(menu)
      return true
    }

    override fun onActionItemClicked(mode: ActionMode, item: MenuItem): Boolean {
      val handled = dispatchEditorSelectionAction(item.itemId)
      if (item.itemId != android.R.id.selectAll) {
        pendingActionModeSeq = 0L
        mode.finish()
      }
      return handled
    }

    override fun onDestroyActionMode(mode: ActionMode) {
      if (floatingActionMode === mode) {
        floatingActionMode = null
        actionModeHiddenForMotion = false
      }
    }

    override fun onGetContentRect(mode: ActionMode, view: View, outRect: Rect) {
      outRect.set(lastMenuLeftPx, lastMenuTopPx, lastMenuRightPx, lastMenuBottomPx)
    }
  }

  private fun populateSelectionMenu(menu: Menu) {
    menu.clear()
    val mask = lastActionMask
    if ((mask and 1) != 0) {
      menu.add(Menu.NONE, android.R.id.copy, 0, android.R.string.copy)
        .setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
    }
    if ((mask and 2) != 0) {
      menu.add(Menu.NONE, android.R.id.cut, 1, android.R.string.cut)
        .setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
    }
    if ((mask and 4) != 0 && clipboardAdapter.hasPlainText()) {
      menu.add(Menu.NONE, android.R.id.paste, 2, android.R.string.paste)
        .setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
    }
    if ((mask and 8) != 0) {
      menu.add(Menu.NONE, android.R.id.selectAll, 3, android.R.string.selectAll)
        .setShowAsAction(MenuItem.SHOW_AS_ACTION_IF_ROOM)
    }
  }

  private fun dispatchEditorSelectionAction(actionId: Int): Boolean {
    if (nativeHandle == 0L || documentBufferController.isAutofillFocused()) return false
    when (actionId) {
      android.R.id.copy -> {
        NativeBridge.nativeSelectionActionCopy(nativeHandle)
        flushPendingClipboardToSystem()
      }
      android.R.id.cut -> {
        NativeBridge.nativeSelectionActionCut(nativeHandle)
        flushPendingClipboardToSystem()
      }
      android.R.id.paste -> {
        val (plain, html) = clipboardAdapter.getRichClip()
        NativeBridge.nativeSelectionActionPaste(nativeHandle, plain, html, null, null)
      }
      android.R.id.selectAll -> {
        NativeBridge.nativeSelectionActionSelectAll(nativeHandle)
      }
      else -> return false
    }
    syncSystemImeFromEditor()
    syncDocumentSelectionFromEditor()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      floatingActionMode?.invalidateContentRect()
    }
    requestFrameAndSchedule()
    return true
  }

  private fun flushPendingClipboardToSystem() {
    if (nativeHandle == 0L) return
    val json = NativeBridge.nativeTakePendingClipboardJson(nativeHandle) ?: return
    val plain = NativeBridge.nativeExtractJsonStringField(json, "text/plain") ?: ""
    val html = NativeBridge.nativeExtractJsonStringField(json, "text/html")
    if (plain.isNotEmpty() || !html.isNullOrEmpty()) {
      clipboardAdapter.setRichClip("AFFiNE", plain, html)
    }
  }

  private val reshowActionModeRunnable: Runnable = Runnable {
    actionModeRetryScheduled = false
    presentFloatingActionModeIfCurrent(pendingActionModeSeq)
  }

  private fun dismissFloatingActionMode(clearPending: Boolean = true) {
    mainHandler.removeCallbacks(reshowActionModeRunnable)
    actionModeRetryScheduled = false
    if (clearPending) {
      pendingActionModeSeq = 0L
    }
    floatingActionMode?.finish()
    floatingActionMode = null
    actionModeHiddenForMotion = false
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)
    super.onCreate(savedInstanceState)
    nativeExport.clean()
    actionBar?.hide()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      window.setDecorFitsSystemWindows(false)
    }

    val nowMs = System.currentTimeMillis()
    nativeHandle = NativeBridge.nativeCreateShellHost(
      java.util.Locale.getDefault().toLanguageTag(),
      nowMs,
      java.util.TimeZone.getDefault().getOffset(nowMs) / 60_000,
      isSystemDark(resources.configuration),
    )
    if (nativeHandle != 0L) {
      audioPlaybackBridge = AudioPlaybackBridge(this, nativeHandle, ::scheduleFrameIfNeeded)
    }
    NativeBridge.registerWakeupListener(nativeHandle) {
      mainHandler.post {
        if (!frameLoopActive || !surfaceReady || nativeHandle == 0L) return@post
        val nextDelayMs = NativeBridge.nativeNextTimerDelayMs(nativeHandle)
        if (NativeBridge.nativeHasPendingFrame(nativeHandle)) {
          scheduleFrameIfNeeded()
        } else if (nextDelayMs >= 0L) {
          mainHandler.removeCallbacks(timerWakeRunnable)
          mainHandler.postDelayed(timerWakeRunnable, nextDelayMs.coerceAtLeast(16L))
        }
      }
    }
    NativeBridge.nativeSetFormFactor(
      nativeHandle,
      resources.configuration.smallestScreenWidthDp,
    )
    NativeBridge.nativeLoadShowcaseDocument(nativeHandle)
    lastImeChangeSeq = NativeBridge.nativeGetTextInputChangeSeq(nativeHandle)
    lastImeTargetHash = NativeBridge.nativeGetImeTargetHash(nativeHandle)
    clipboardAdapter = AndroidClipboardAdapter(
      getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager,
    )
    documentBufferController = HostDocumentBufferController(
      documentStore = documentStore,
      imeProvider = { imeController },
      autofillProvider = { autofillController },
      onDocumentPreviewUpdated = { _ ->
        syncDocumentSelectionFromEditor()
      },
    )
    val onImeMutated: () -> Unit = {
      syncSystemImeFromEditor()
      syncDocumentSelectionFromEditor()
      requestFrameAndSchedule()
    }
    val onImeTextEdited: (String) -> Unit = { text ->
      if (imeController.selectionStart() == imeController.selectionEnd()) {
        dismissFloatingActionMode()
      }
      documentBufferController.onImeTextEdited(text)
    }
    imeController = AffineImeController(
      handleProvider = { nativeHandle },
      onMutated = onImeMutated,
      onTextEdited = onImeTextEdited,
    )
    val onContextMenuAction: (Int) -> Boolean = { actionId ->
      dispatchEditorSelectionAction(actionId)
    }
    backDispatcher = AndroidBackDispatcher(
      sdkInt = Build.VERSION.SDK_INT,
      handleProvider = { nativeHandle },
      onMutated = { requestFrameAndSchedule() },
      onDestinationChanged = { dest ->
        dismissFloatingActionMode()
        if (dest != null) {
          currentDestination = dest
          documentBufferController.onRouteChanged(dest)
        }
        requestFrameAndSchedule()
      },
      onSystemExit = { finish() },
    )
    surfaceView = AffineSurfaceView(
      context = this,
      handleProvider = { nativeHandle },
      onMutated = onImeMutated,
      onTextEdited = onImeTextEdited,
      onContextMenuAction = onContextMenuAction,
      autofillProvider = { autofillController },
      onTouchDispatched = {
        syncSystemImeFromEditor()
        syncDocumentSelectionFromEditor()
        requestFrameAndSchedule()
      },
      onCursorUpdatesRequested = {
        pushCursorAnchorInfo()
      },
    ).apply {
      holder.addCallback(this@MainActivity)
    }
    documentHandleView = DocumentSelectionHandleView(
      context = this,
      targetSurfaceView = surfaceView,
      handleProvider = { nativeHandle },
      isSuppressed = { !frameLoopActive || !surfaceReady || documentBufferController.isAutofillFocused() },
      onSelectionMutated = {
        syncSystemImeFromEditor()
        syncDocumentSelectionFromEditor()
        requestFrameAndSchedule()
      },
      onDragStarted = { dismissFloatingActionMode(clearPending = false) },
    )
    rootContainer = FrameLayout(this).apply {
      setBackgroundColor(clearColorArgb)
      addView(
        surfaceView,
        FrameLayout.LayoutParams(
          FrameLayout.LayoutParams.MATCH_PARENT,
          FrameLayout.LayoutParams.MATCH_PARENT,
        ),
      )
      addView(
        documentHandleView,
        FrameLayout.LayoutParams(
          FrameLayout.LayoutParams.MATCH_PARENT,
          FrameLayout.LayoutParams.MATCH_PARENT,
        ),
      )
    }
    setContentView(rootContainer)

    installInsetsBridge(rootContainer)
    syncStatusBarAppearance()
    installPredictiveBackBridge()
    configureAutofillIfSupported()

    bootstrapCoordinator = AndroidBootstrapCoordinator(
      handleProvider = { nativeHandle },
      filesDirProvider = { filesDir.absolutePath },
    )
    shareIntentBridge = ShareIntentBridge(handleProvider = { nativeHandle })
    NativeBridge.nativeShellMountWorkspaces(
      nativeHandle, filesDir.absolutePath, "[]", System.currentTimeMillis(),
    )
    startCloudRuntime()
    applyAccountRestoreState("pending")
    retryBootstrapIfNeeded(manual = true) {
      if (cloudBridge?.restore() != true) applyAccountRestoreState("failed")
    }
    forwardAuthCallback(intent)
    forwardShellLink(intent)
  }

  private fun applyAccountRestoreState(state: String) {
    if (nativeHandle != 0L &&
      NativeBridge.nativeApplyCloudEvent(nativeHandle, """{"type":"accountRestore","state":"$state"}""")
    ) requestFrameAndSchedule()
  }

  /**
   * Start the Rust cloud runtime. Rust `AuthCoordinator` loads the stored accounts, imports the
   * `0.27.5` DataStore sessions once, and owns every refresh. A Keystore key that Direct Boot
   * keeps out of reach leaves the accounts locked, never signed out; `onResume` loads again.
   */
  private fun startCloudRuntime() {
    val installationId = runCatching {
      AuthSessionStore(filesDir.absolutePath).getOrCreateInstallationId()
    }.getOrNull() ?: return
    cloudBridge = CloudHostBridge.start(
      filesDir = filesDir.absolutePath,
      installationId = installationId,
      deviceName = Build.MODEL,
      cipher = AuthTokenCipher(),
      openBrowser = { url, current -> mainHandler.post { if (current()) openCustomTab(url, null, null) } },
      onEvent = { type, json ->
        if (type in setOf("signInStep", "account", "accountRestore", "accessChanged", "error", "signedIn", "signOut")) {
          val step = if (type == "signInStep") NativeBridge.nativeExtractJsonStringField(json, "step") else null
          val attempt = CloudHostBridge.authAttempt(json)
          mainHandler.post {
            pendingBrowserAuth.onEvent(type, step, attempt)
            if (nativeHandle != 0L && NativeBridge.nativeApplyCloudEvent(nativeHandle, json)) {
              requestFrameAndSchedule()
              if (type == "account" || type == "accessChanged" || type == "signedIn" || type == "signOut") {
                drainPendingShareIntentIfReady()
              }
            }
          }
        }
        if (needsCloudRestore(type, json, NativeBridge::nativeExtractJsonStringField)) {
          cloudNeedsRestore.set(true)
        }
      },
      openAuthorize = { url, origin, attempt, current ->
        mainHandler.post { if (current()) openCustomTab(url, origin, attempt) }
      },
    )
  }

  /**
   * Open the sign-in page in a Custom Tab. The extras ask a browser that supports Custom Tabs
   * for one without the support library; any other browser opens the page as usual.
   */
  private fun openCustomTab(url: String, origin: String?, attempt: Long?) {
    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
      addCategory(Intent.CATEGORY_BROWSABLE)
      putExtras(Bundle().apply { putBinder(CUSTOM_TABS_SESSION_EXTRA, null) })
      putExtra(CUSTOM_TABS_SHARE_STATE_EXTRA, 2)
    }
    if (origin != null && attempt != null) {
      pendingBrowserAuth.begin(origin, attempt)
    }
    if (runCatching { startActivity(intent) }.isFailure && origin != null && attempt != null) {
      val bridge = cloudBridge ?: return
      pendingBrowserAuth.consumeCancelOrigin(
        currentAttempt = { bridge.currentAuthAttempt() },
        expectedAttempt = attempt,
      )?.let { cancelOrigin ->
        bridge.signIn(cancelOrigin, 6, null)
      }
    }
  }

  /**
   * Pass an `affine://authentication` sign-in callback to Rust. Rust checks its shape and the
   * started sign-in; the host never logs the URL.
   */
  private fun forwardAuthCallback(intent: Intent?): Boolean {
    val data = intent?.dataString ?: return false
    if (!CloudHostBridge.isAuthCallback(data)) return false
    val handled = cloudBridge?.handleOpenUrl(data) == true
    if (handled) {
      pendingBrowserAuth.onCallbackForwarded()
      intent.data = null
    }
    return handled
  }

  /**
   * Pass an `affine://workspace/`, `affine://share/`, or `affine://invite/` link to the shell.
   * Rust reads only IDs from it and waits with a workspace link until the shell mounted its
   * workspaces; the host never logs the URL.
   */
  private fun forwardShellLink(intent: Intent?): Boolean {
    val data = intent?.dataString ?: return false
    val scheme = intent.data?.scheme
    if (nativeHandle == 0L || (!scheme.equals("affine", ignoreCase = true) &&
        !scheme.equals("https", ignoreCase = true))) return false
    val opened = NativeBridge.nativeShellOpenUrl(nativeHandle, data)
    if (opened) {
      intent.data = null
      requestFrameAndSchedule()
    }
    return opened
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    forwardAuthCallback(intent)
    forwardShellLink(intent)
    bootstrap.onLifecycleEntry(
      retry = ::retryOnEntry,
      drainShares = ::drainPendingShareIntentIfReady,
    )
  }

  /** Frees the block search index of the shown workspace once the app is hidden or the system
   * runs low on memory. The next search builds it again. */
  override fun onTrimMemory(level: Int) {
    super.onTrimMemory(level)
    if (nativeHandle != 0L && level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
      NativeBridge.nativeShellReleaseMemory(nativeHandle)
    }
  }

  override fun onResume() {
    super.onResume()
    bootstrap.onResume()
    syncSystemDark(resources.configuration)
    if (cloudNeedsRestore.getAndSet(false)) cloudBridge?.restore()
    cloudBridge?.tick()
    if (pendingBrowserAuth.hasPending()) {
      val checkPendingCancel = Runnable {
        val bridge = cloudBridge
        if (bridge != null) {
          pendingBrowserAuth.consumeCancelOrigin(
            currentAttempt = { bridge.currentAuthAttempt() },
          )?.let { cancelOrigin ->
            bridge.signIn(cancelOrigin, 6, null)
          }
        }
      }
      val decor = window?.decorView
      if (decor != null && decor.isAttachedToWindow) {
        decor.post(checkPendingCancel)
      } else {
        mainHandler.post(checkPendingCancel)
      }
    }
    bootstrap.onLifecycleEntry(
      retry = ::retryOnEntry,
      drainShares = ::drainPendingShareIntentIfReady,
    )
  }

  override fun onPause() {
    bootstrap.onPause()
    super.onPause()
  }

  private fun retryOnEntry() {
    if (bootstrap.outcome?.probeFailure != null) scheduleProbeRetry()
    else retryBootstrapIfNeeded(manual = false)
  }

  private fun scheduleProbeRetry() {
    bootstrap.scheduleProbeRetry(
      post = { task, delay -> mainHandler.postDelayed(task, delay) },
      retry = {
        if (nativeHandle != 0L && !isFinishing && !isDestroyed &&
          !NativeBridge.nativeShellHasMountedWorkspace(nativeHandle)) {
          retryBootstrapIfNeeded(manual = false)
        }
      },
    )
  }

  private fun drainPendingShareIntentIfReady() {
    if (nativeHandle == 0L || !::shareIntentBridge.isInitialized || bootstrap.shareOutcome == null) {
      return
    }
    val ingestNow: (ShareIntentBridge.ShareDrainTarget) -> Int = { target ->
      require(target is ShareIntentBridge.ShareDrainTarget.DurableWorkspace)
      val ingested = NativeBridge.nativeIngestSharedItems(
        nativeHandle,
        target.storageKey,
        "",
        System.currentTimeMillis(),
        target.scope,
      )
      if (ingested > 0) {
        requestFrameAndSchedule()
      }
      ingested
    }
    val inbox = ShareDiskInbox(java.io.File(filesDir, ShareDiskInbox.DEFAULT_DIR_NAME))
    shareIntentBridge.triggerDiskInboxDrainAsync(
      inbox = inbox,
      drainTargetProvider = { bootstrap.shareTarget(nativeHandle, filesDir.absolutePath, it.scope) },
      isReady = { nativeHandle != 0L && bootstrap.shareOutcome != null },
      ingestNative = ingestNow,
      runNative = { block ->
        val latch = java.util.concurrent.CountDownLatch(1)
        mainHandler.post {
          try {
            block()
          } finally {
            latch.countDown()
          }
        }
        latch.await(5L, java.util.concurrent.TimeUnit.SECONDS)
      },
      onBatchQuarantined = {
        mainHandler.post {
          android.widget.Toast.makeText(
            applicationContext,
            "Skipped a corrupted shared item batch",
            android.widget.Toast.LENGTH_SHORT,
          ).show()
        }
      },
    )
  }

  fun retryBootstrapIfNeeded(
    manual: Boolean = true,
    onComplete: (BootstrapOutcome) -> Unit = {},
  ) {
    if (nativeHandle == 0L) return
    val current = bootstrap.outcome
    val plan = bootstrap.retryPlan
    if (plan == AndroidBootstrapCoordinator.Retry.NONE && current != null) {
      onComplete(current)
      return
    }
    val run = bootstrap.begin(manual) ?: return
    if (current == null || plan == AndroidBootstrapCoordinator.Retry.RESTART) {
      bootstrapCoordinator.start(
        capture = { done -> LegacyLocalStorageProbe(this).capture(onResult = done) },
        onComplete = { applyBootstrapOutcome(run, it, onComplete) },
      )
      return
    }
    bootstrapRetryExecutor.execute {
      var updated: BootstrapOutcome = current
      try {
        updated = bootstrapCoordinator.retryFailedWorkspaces(current)
      } catch (_: Throwable) {
        updated = current
      } finally {
        mainHandler.post { applyBootstrapOutcome(run, updated, onComplete) }
      }
    }
  }

  override fun onStart() {
    super.onStart()
    registerNetworkMeteringObservers()
    frameLoopActive = true
    scheduleFrameIfNeeded()
  }

  private var audioPlaybackBridge: AudioPlaybackBridge? = null
  private var networkCallback: ConnectivityManager.NetworkCallback? = null
  private var restrictBackgroundReceiver: BroadcastReceiver? = null
  private var connectivityManager: ConnectivityManager? = null

  private fun evaluateAndPushNetworkUnmetered(caps: NetworkCapabilities? = null) {
    if (nativeHandle == 0L) return
    val cm = connectivityManager ?: (getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager)
    if (cm == null) {
      NativeBridge.nativeSetNetworkUnmetered(nativeHandle, false)
      return
    }
    val unmetered = try {
      val effectiveCaps = caps ?: cm.getNetworkCapabilities(cm.activeNetwork)
      val hasInternet = effectiveCaps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true
      val isValidated = effectiveCaps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
      val notMetered = effectiveCaps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) == true
      val dataSaverOff =
        cm.restrictBackgroundStatus != ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED
      hasInternet && isValidated && notMetered && dataSaverOff
    } catch (_: SecurityException) {
      false
    }
    NativeBridge.nativeSetNetworkUnmetered(nativeHandle, unmetered)
  }

  private fun registerNetworkMeteringObservers() {
    val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
    connectivityManager = cm
    var observerFailed = false
    if (networkCallback == null) {
      val cb = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
          mainHandler.post { evaluateAndPushNetworkUnmetered() }
        }
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
          mainHandler.post { evaluateAndPushNetworkUnmetered(caps) }
        }
        override fun onLost(network: Network) {
          mainHandler.post { evaluateAndPushNetworkUnmetered() }
        }
      }
      try {
        cm.registerDefaultNetworkCallback(cb)
        networkCallback = cb
      } catch (_: SecurityException) {
        observerFailed = true
        if (nativeHandle != 0L) NativeBridge.nativeSetNetworkUnmetered(nativeHandle, false)
      }
    }
    if (restrictBackgroundReceiver == null) {
      val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
          evaluateAndPushNetworkUnmetered()
        }
      }
      val filter = IntentFilter(ConnectivityManager.ACTION_RESTRICT_BACKGROUND_CHANGED)
      try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
          registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
          registerReceiver(receiver, filter)
        }
        restrictBackgroundReceiver = receiver
      } catch (_: SecurityException) {
        observerFailed = true
        if (nativeHandle != 0L) NativeBridge.nativeSetNetworkUnmetered(nativeHandle, false)
      }
    }
    if (!observerFailed) {
      evaluateAndPushNetworkUnmetered()
    }
  }

  private fun unregisterNetworkMeteringObservers() {
    networkCallback?.let { cb ->
      try {
        connectivityManager?.unregisterNetworkCallback(cb)
      } catch (_: RuntimeException) {
      }
    }
    networkCallback = null
    restrictBackgroundReceiver?.let { receiver ->
      try {
        unregisterReceiver(receiver)
      } catch (_: RuntimeException) {
      }
    }
    restrictBackgroundReceiver = null
  }

  private val nativeExport by lazy {
    NativeDocumentExport(this, { generation ->
      nativeHandle != 0L && NativeBridge.nativeExportIsCurrent(nativeHandle, generation)
    }) { generation, outcome ->
      if (nativeHandle != 0L) NativeBridge.nativeFinishExport(nativeHandle, generation, outcome.code)
    }
  }

  private val nativeMediaPicker by lazy {
    ShellMediaPicker(this) { request, name, mime, bytes ->
      if (nativeHandle != 0L &&
        NativeBridge.nativeIngestMedia(nativeHandle, request, name, mime, bytes)
      ) requestFrameAndSchedule()
    }
  }

  @Deprecated("Uses the result callback of the framework Activity.")
  override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
    if (!nativeExport.onResult(requestCode, resultCode, data) &&
      !nativeMediaPicker.onResult(requestCode, resultCode, data)
    ) {
      super.onActivityResult(requestCode, resultCode, data)
    }
  }

  override fun onStop() {
    unregisterNetworkMeteringObservers()
    frameLoopActive = false
    audioPlaybackBridge?.pauseActiveForLifecycle()
    mainHandler.removeCallbacks(timerWakeRunnable)
    dismissFloatingActionMode()
    if (::documentHandleView.isInitialized) documentHandleView.clear()
    if (frameCallbackPosted) {
      Choreographer.getInstance().removeFrameCallback(this)
      frameCallbackPosted = false
    }
    if (nativeHandle != 0L) {
      NativeBridge.nativeShellFlushWorkspace(nativeHandle)
      NativeBridge.nativeStorageCheckpointAllPassive(nativeHandle)
    }
    super.onStop()
  }

  private fun applyBootstrapOutcome(
    run: Long,
    outcome: BootstrapOutcome,
    onComplete: (BootstrapOutcome) -> Unit,
  ) {
    if (nativeHandle == 0L || !bootstrap.finish(run, outcome, ::mountShellWorkspace)) return
    reportBootstrapCatalog(outcome)
    drainPendingShareIntentIfReady()
    requestFrameAndSchedule()
    onComplete(outcome)
    scheduleProbeRetry()
  }

  private fun reportBootstrapCatalog(outcome: BootstrapOutcome) {
    val localReady = outcome.isComplete &&
      (bootstrap.workspaceMounted || outcome.connectedWorkspaceKeys.isEmpty())
    NativeBridge.nativeApplyCloudEvent(
      nativeHandle,
      """{"type":"androidBootstrap","localCatalogReady":$localReady,"legacyProbePending":${bootstrap.probeRetryPending}}""",
    )
  }

  /**
   * Lists the shell workspaces of [outcome] in the shell and mounts the one that it showed
   * last, else the first; `null` when the outcome opened none.
   */
  private fun mountShellWorkspace(outcome: BootstrapOutcome): Boolean? {
    if (nativeHandle == 0L) return null
    val workspaceIds = bootstrapCoordinator.releaseForShell(outcome)
    if (workspaceIds.isEmpty()) return null
    val mounted = NativeBridge.nativeShellMountWorkspaces(
      nativeHandle,
      filesDir.absolutePath,
      AndroidBootstrapCoordinator.toJsonStringArray(workspaceIds),
      System.currentTimeMillis(),
    )
    if (mounted) forwardShellLink(intent)
    return mounted
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    syncSystemDark(newConfig)
  }

  /** Lets the shell follow the system dark mode while the activity runs. */
  private fun syncSystemDark(config: Configuration) {
    if (nativeHandle != 0L && NativeBridge.nativeShellSetSystemDark(nativeHandle, isSystemDark(config))) {
      requestFrameAndSchedule()
    }
  }

  private fun isSystemDark(config: Configuration): Boolean =
    (config.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES

  override fun onDestroy() {
    unregisterNetworkMeteringObservers()
    audioPlaybackBridge?.close()
    audioPlaybackBridge = null
    bootstrap.onDestroy()
    if (::surfaceView.isInitialized) surfaceView.cancelAccessibilitySync()
    if (::documentHandleView.isInitialized) documentHandleView.clear()
    cloudBridge?.close()
    cloudBridge = null
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      if (backCallbackRegistered) {
        backCallback?.let { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
      }
      backCallback = null
    }
    if (nativeHandle != 0L) {
      NativeBridge.unregisterWakeupListener(nativeHandle)
      NativeBridge.nativeDestroyHost(nativeHandle)
      nativeHandle = 0L
    }
    super.onDestroy()
  }

  override fun doFrame(frameTimeNanos: Long) {
    frameCallbackPosted = false
    if (!frameLoopActive || !surfaceReady || nativeHandle == 0L) return
    NativeBridge.nativeOnFrameTick(nativeHandle, frameTimeNanos)
    audioPlaybackBridge?.drainPendingCommands()
    surfaceView.syncShellAccessibility()
    syncBackCallback()
    when (NativeBridge.nativeTakeShellHaptic(nativeHandle)) {
      1 -> surfaceView.performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS)
      3 -> surfaceView.performHapticFeedback(android.view.HapticFeedbackConstants.CLOCK_TICK)
      4 -> surfaceView.performHapticFeedback(
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) android.view.HapticFeedbackConstants.CONFIRM
        else android.view.HapticFeedbackConstants.VIRTUAL_KEY,
      )
    }
    val mediaRequest = NativeBridge.nativeTakeMediaRequest(nativeHandle)
    if (mediaRequest != 0) nativeMediaPicker.open(mediaRequest)
    NativeBridge.nativeTakeExport(nativeHandle)?.let(nativeExport::submit)
    val pageReadonlyNow = NativeBridge.nativeIsPageReadonly(nativeHandle)
    if (lastObservedPageReadonly && !pageReadonlyNow) {
      if (ShareDiskInbox(java.io.File(filesDir, ShareDiskInbox.DEFAULT_DIR_NAME)).hasPendingManifests()) {
        drainPendingShareIntentIfReady()
      }
    }
    lastObservedPageReadonly = pageReadonlyNow
    drainPendingOpenUrl(this, nativeHandle)
    syncStatusBarAppearance()
    syncSystemImeFromEditor()
    syncDocumentSelectionFromEditor()
    scheduleFrameIfNeeded()
  }

  override fun surfaceCreated(holder: SurfaceHolder) {
    surfaceReady = true
    if (nativeHandle != 0L) {
      NativeBridge.nativeOnSurfaceCreated(nativeHandle, holder.surface)
      requestFrameAndSchedule()
    }
  }

  override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
    if (nativeHandle != 0L) {
      NativeBridge.nativeOnSurfaceChanged(nativeHandle, format, width, height)
      syncDocumentSelectionFromEditor()
      if (surfaceReady && width > 0 && height > 0) {
        requestFrameAndSchedule()
      }
    }
  }

  private fun presentFloatingActionModeIfCurrent(reqSeq: Long) {
    if (
      !frameLoopActive ||
      nativeHandle == 0L ||
      !::surfaceView.isInitialized ||
      reqSeq <= 0L ||
      reqSeq != pendingActionModeSeq
    ) {
      return
    }
    if (documentBufferController.isAutofillFocused()) {
      return
    }
    if (!NativeBridge.nativeFillDocumentSelectionGeometry(nativeHandle, docSelectionBuf)) {
      return
    }
    val hasSelection = docSelectionBuf[0] >= 0.5f
    val menuVisible = docSelectionBuf[13] >= 0.5f
    val actionMask = docSelectionBuf[18].toInt()
    if (!hasSelection || !menuVisible || actionMask == 0) {
      return
    }
    val density = resources.displayMetrics.density
    lastMenuLeftPx = (docSelectionBuf[14] * density).toInt().coerceAtLeast(0)
    lastMenuTopPx = (docSelectionBuf[15] * density).toInt().coerceAtLeast(0)
    lastMenuRightPx = ((docSelectionBuf[14] + docSelectionBuf[16]) * density).toInt().coerceAtLeast(lastMenuLeftPx + 2)
    lastMenuBottomPx = ((docSelectionBuf[15] + docSelectionBuf[17]) * density).toInt().coerceAtLeast(lastMenuTopPx + 2)
    lastActionMask = actionMask
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      if (!surfaceView.hasFocus()) {
        surfaceView.requestFocus()
      }
      floatingActionMode?.finish()
      floatingActionMode = null
      actionModeHiddenForMotion = false
      floatingActionMode = surfaceView.startActionMode(
        floatingActionCallback,
        ActionMode.TYPE_FLOATING,
      )
    }
  }

  private fun syncDocumentSelectionFromEditor() {
    if (nativeHandle == 0L || !::surfaceView.isInitialized || !::documentHandleView.isInitialized) {
      return
    }
    flushPendingClipboardToSystem()
    if (documentBufferController.isAutofillFocused()) {
      documentHandleView.clear()
      pendingActionModeSeq = 0L
      dismissFloatingActionMode()
      return
    }
    val density = resources.displayMetrics.density
    if (!NativeBridge.nativeFillDocumentSelectionGeometry(nativeHandle, docSelectionBuf)) {
      documentHandleView.clear()
      dismissFloatingActionMode()
      return
    }
    documentHandleView.updateFromDocumentBuffer(docSelectionBuf, density)
    val hasSelection = docSelectionBuf[0] >= 0.5f
    val isCollapsed = docSelectionBuf[1] >= 0.5f
    val menuVisible = docSelectionBuf[13] >= 0.5f
    val actionMask = docSelectionBuf[18].toInt()
    val suppressedForMotion = docSelectionBuf[19] >= 0.5f
    val menuReqSeq = NativeBridge.nativeGetSelectionMenuRequestSeq(nativeHandle)
    val seqAdvanced = menuReqSeq != lastMenuRequestSeq && menuReqSeq > 0L

    if (!hasSelection || actionMask == 0 || !menuVisible || suppressedForMotion) {
      dismissFloatingActionMode(clearPending = !hasSelection || actionMask == 0)
      return
    }

    val curCaretOffset = imeController.selectionStart()
    val curBlockHash = NativeBridge.nativeGetFocusedBlockHash(nativeHandle)
    if (
      !seqAdvanced &&
      isCollapsed &&
      (!lastMenuWasCollapsed || curCaretOffset != lastCollapsedMenuOffset || curBlockHash != lastCollapsedMenuBlockHash)
    ) {
      dismissFloatingActionMode()
      return
    }

    val leftPx = (docSelectionBuf[14] * density).toInt().coerceAtLeast(0)
    val topPx = (docSelectionBuf[15] * density).toInt().coerceAtLeast(0)
    val rightPx = ((docSelectionBuf[14] + docSelectionBuf[16]) * density).toInt().coerceAtLeast(leftPx + 2)
    val bottomPx = ((docSelectionBuf[15] + docSelectionBuf[17]) * density).toInt().coerceAtLeast(topPx + 2)
    val rectChanged = leftPx != lastMenuLeftPx || topPx != lastMenuTopPx ||
      rightPx != lastMenuRightPx || bottomPx != lastMenuBottomPx
    val maskChanged = actionMask != lastActionMask
    lastMenuLeftPx = leftPx
    lastMenuTopPx = topPx
    lastMenuRightPx = rightPx
    lastMenuBottomPx = bottomPx
    lastActionMask = actionMask

    if (seqAdvanced) {
      lastMenuRequestSeq = menuReqSeq
      pendingActionModeSeq = menuReqSeq
      lastMenuWasCollapsed = isCollapsed
      lastCollapsedMenuOffset = curCaretOffset
      lastCollapsedMenuBlockHash = curBlockHash
      dismissFloatingActionMode(clearPending = false)
      surfaceView.post { presentFloatingActionModeIfCurrent(menuReqSeq) }
    } else if (floatingActionMode != null) {
      if (maskChanged) {
        floatingActionMode?.invalidate()
      }
      if (rectChanged && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
        floatingActionMode?.invalidateContentRect()
      }
    } else if (pendingActionModeSeq > 0L && pendingActionModeSeq == menuReqSeq && !actionModeRetryScheduled) {
      // State-driven re-present whenever soft-keyboard launch (e.g. cold Gboard ~675ms)
      // or transient scroll/drag motion finished tearing down the floating ActionMode.
      actionModeRetryScheduled = true
      mainHandler.postDelayed(reshowActionModeRunnable, 80L)
    }
  }

  /**
   * H-S2: Push editor-initiated selection, block-focus, and caret-anchor changes to Android
   * `InputMethodManager` so Gboard/IME candidates stay aligned after Markdown transforms,
   * touch caret placement, or block splits/merges.
   */
  private fun syncSystemImeFromEditor() {
    if (nativeHandle == 0L || !::surfaceView.isInitialized) return
    val nextSeq = NativeBridge.nativeGetTextInputChangeSeq(nativeHandle)
    val nextTargetHash = NativeBridge.nativeGetImeTargetHash(nativeHandle)
    val wantsKeyboard = NativeBridge.nativeWantsSoftwareKeyboard(nativeHandle)
    val wantsCodeInput = NativeBridge.nativeWantsCodeInput(nativeHandle)
    val action = imeSyncAction(
      seqChanged = nextSeq != lastImeChangeSeq,
      targetChanged = nextTargetHash != lastImeTargetHash,
      wantsKeyboardChanged = wantsKeyboard != lastWantsKeyboard,
      codeModeChanged = wantsCodeInput != lastWantsCodeInput,
      wantsKeyboard = wantsKeyboard,
    ) ?: return
    lastImeChangeSeq = nextSeq
    lastImeTargetHash = nextTargetHash
    lastWantsKeyboard = wantsKeyboard
    lastWantsCodeInput = wantsCodeInput
    val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
    if (!wantsKeyboard) {
      imm.hideSoftInputFromWindow(surfaceView.windowToken, 0)
    }
    if (action == ImeSync.RESTART) {
      imm.restartInput(surfaceView)
    } else if (action == ImeSync.UPDATE_SELECTION) {
      imm.updateSelection(
        surfaceView,
        imeController.selectionStart(),
        imeController.selectionEnd(),
        imeController.composingStart(),
        imeController.composingEnd(),
      )
    }
    if (wantsKeyboard) {
      pushCursorAnchorInfo(imm)
    }
  }

  private fun pushCursorAnchorInfo(existingImm: InputMethodManager? = null) {
    if (nativeHandle == 0L || !::surfaceView.isInitialized) return
    val imm = existingImm
      ?: (getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)
      ?: return
    val density = resources.displayMetrics.density.coerceAtLeast(1f)
    val cx = NativeBridge.nativeGetCaretRectDpX(nativeHandle) * density
    val cy = NativeBridge.nativeGetCaretRectDpY(nativeHandle) * density
    val ch = NativeBridge.nativeGetCaretRectDpHeight(nativeHandle) * density
    val loc = IntArray(2)
    surfaceView.getLocationOnScreen(loc)
    val matrix = android.graphics.Matrix(surfaceView.matrix).apply {
      postTranslate(loc[0].toFloat(), loc[1].toFloat())
    }
    val anchor = CursorAnchorInfo.Builder()
      .setMatrix(matrix)
      .setSelectionRange(imeController.selectionStart(), imeController.selectionEnd())
      .setInsertionMarkerLocation(cx, cy, cy + ch * 0.8f, cy + ch, CursorAnchorInfo.FLAG_HAS_VISIBLE_REGION)
      .build()
    imm.updateCursorAnchorInfo(surfaceView, anchor)
  }

  override fun surfaceDestroyed(holder: SurfaceHolder) {
    surfaceReady = false
    if (::documentHandleView.isInitialized) documentHandleView.clear()
    dismissFloatingActionMode()
    mainHandler.removeCallbacks(timerWakeRunnable)
    if (frameCallbackPosted) {
      Choreographer.getInstance().removeFrameCallback(this)
      frameCallbackPosted = false
    }
    if (nativeHandle != 0L) {
      NativeBridge.nativeOnSurfaceDestroyed(nativeHandle)
    }
  }

  private fun requestFrameAndSchedule() {
    if (nativeHandle == 0L) return
    audioPlaybackBridge?.drainPendingCommands()
    NativeBridge.nativeRequestFrame(nativeHandle)
    scheduleFrameIfNeeded()
  }

  private fun scheduleFrameIfNeeded() {
    if (!frameLoopActive || !surfaceReady || frameCallbackPosted || nativeHandle == 0L) return
    mainHandler.removeCallbacks(timerWakeRunnable)
    if (NativeBridge.nativeHasPendingFrame(nativeHandle)) {
      frameCallbackPosted = true
      Choreographer.getInstance().postFrameCallback(this)
      return
    }
    val nextDelayMs = NativeBridge.nativeNextTimerDelayMs(nativeHandle)
    if (NativeBridge.nativeHasPendingFrame(nativeHandle)) {
      frameCallbackPosted = true
      Choreographer.getInstance().postFrameCallback(this)
    } else if (nextDelayMs >= 0L) {
      mainHandler.postDelayed(timerWakeRunnable, nextDelayMs.coerceAtLeast(16L))
    }
  }

  @Suppress("DEPRECATION")
  private fun syncStatusBarAppearance() {
    if (nativeHandle == 0L) return
    val isDark = NativeBridge.nativeIsDarkTheme(nativeHandle)
    if (lastDarkTheme == isDark) return
    lastDarkTheme = isDark
    val isLight = !isDark
    val bg = if (isDark) 0xFF141414.toInt() else 0xFFFFFFFF.toInt()
    clearColorArgb = bg
    if (::rootContainer.isInitialized) {
      rootContainer.setBackgroundColor(bg)
    }
    window.decorView.setBackgroundColor(bg)
    window.statusBarColor = Color.TRANSPARENT
    window.navigationBarColor = Color.TRANSPARENT
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      window.isNavigationBarContrastEnforced = false
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
        WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
      val appearance = if (isLight) mask else 0
      window.insetsController?.setSystemBarsAppearance(appearance, mask)
    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      val decor = window.decorView
      var flags = decor.systemUiVisibility
      flags = if (isLight) {
        flags or View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
      } else {
        flags and View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR.inv()
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        flags = if (isLight) {
          flags or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        } else {
          flags and View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR.inv()
        }
      }
      decor.systemUiVisibility = flags
    }
  }

  @Suppress("DEPRECATION")
  override fun onBackPressed() {
    if (floatingActionMode != null) {
      dismissFloatingActionMode()
      return
    }
    if (nativeHandle != 0L && NativeBridge.nativeHandleBack(nativeHandle)) {
      syncDocumentSelectionFromEditor()
      requestFrameAndSchedule()
      return
    }
    val consumed = backDispatcher.onLegacyBackPressed(invokeSystemExit = false)
    if (!consumed) {
      super.onBackPressed()
    }
  }

  private fun installInsetsBridge(root: View) {
    root.setOnApplyWindowInsetsListener { v, insets ->
      forwardInsets(v, insets)
      insets
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      root.setWindowInsetsAnimationCallback(
        object : WindowInsetsAnimation.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
          override fun onProgress(
            insets: WindowInsets,
            runningAnimations: MutableList<WindowInsetsAnimation>,
          ): WindowInsets {
            forwardInsets(root, insets)
            return insets
          }
        },
      )
    }
  }

  @Suppress("DEPRECATION")
  private fun forwardInsets(root: View, insets: WindowInsets) {
    if (nativeHandle == 0L) return
    val density = resources.displayMetrics.density
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val bars = insets.getInsets(
        WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout(),
      )
      val ime = insets.getInsets(WindowInsets.Type.ime())
      // Inset the SurfaceView container to systemBars() so the editor top bar and
      // bottom toolbar stay clear of the status bar and navigation gesture bar.
      if (root.paddingLeft != bars.left || root.paddingTop != bars.top ||
        root.paddingRight != bars.right || root.paddingBottom != bars.bottom
      ) {
        root.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      }
      val imeAboveBars = maxOf(0, ime.bottom - bars.bottom)
      NativeBridge.nativeOnSurfaceInsetsPx(
        nativeHandle,
        0,
        0,
        0,
        0,
        imeAboveBars,
        density,
      )
    } else {
      val left = insets.systemWindowInsetLeft
      val top = insets.systemWindowInsetTop
      val right = insets.systemWindowInsetRight
      val bottom = insets.systemWindowInsetBottom
      if (root.paddingLeft != left || root.paddingTop != top ||
        root.paddingRight != right || root.paddingBottom != bottom
      ) {
        root.setPadding(left, top, right, bottom)
      }
      NativeBridge.nativeOnSurfaceInsetsPx(
        nativeHandle,
        0,
        0,
        0,
        0,
        0,
        density,
      )
    }
    syncDocumentSelectionFromEditor()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      floatingActionMode?.invalidateContentRect()
    }
    requestFrameAndSchedule()
  }

  private var backCallbackRegistered = false

  private fun syncBackCallback() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
    val callback = backCallback ?: return
    val canGoBack = floatingActionMode != null ||
      (nativeHandle != 0L && NativeBridge.nativeShellHasBackDestination(nativeHandle))
    if (canGoBack == backCallbackRegistered) return
    if (canGoBack) {
      onBackInvokedDispatcher.registerOnBackInvokedCallback(
        OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback,
      )
    } else {
      onBackInvokedDispatcher.unregisterOnBackInvokedCallback(callback)
    }
    backCallbackRegistered = canGoBack
  }

  private fun commitShellBack() {
    when {
      floatingActionMode != null -> dismissFloatingActionMode()
      nativeHandle != 0L && NativeBridge.nativeHandleBack(nativeHandle) -> {
        syncDocumentSelectionFromEditor()
        requestFrameAndSchedule()
      }
      else -> moveTaskToBack(false)
    }
    syncBackCallback()
  }

  private fun installPredictiveBackBridge() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
      backCallback = object : OnBackAnimationCallback {
        override fun onBackStarted(backEvent: BackEvent) = Unit

        override fun onBackProgressed(backEvent: BackEvent) {
          if (floatingActionMode != null || nativeHandle == 0L ||
            !NativeBridge.nativeShellHasBackDestination(nativeHandle)
          ) return
          val sign = if (backEvent.swipeEdge == BackEvent.EDGE_LEFT) 1 else -1
          surfaceView.translationX = sign * surfaceView.width * 0.15f * backEvent.progress
        }

        override fun onBackCancelled() {
          surfaceView.animate().translationX(0f).setDuration(150).start()
        }

        override fun onBackInvoked() {
          surfaceView.animate().cancel()
          surfaceView.translationX = 0f
          commitShellBack()
        }
      }
    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      backCallback = OnBackInvokedCallback { commitShellBack() }
    }
    syncBackCallback()
  }

  private fun configureAutofillIfSupported() {
    val platformBackend = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
      NativeBridge.nativeShouldExposeAutofill(Build.VERSION.SDK_INT)
    ) {
      getSystemService(AutofillManager::class.java)?.let { manager ->
        SystemAutofillPlatformBackend(surfaceView, manager)
      }
    } else {
      null
    }
    autofillController = AndroidAutofillController(
      sdkInt = Build.VERSION.SDK_INT,
      handleProvider = { nativeHandle },
      backend = platformBackend,
      onMutated = { requestFrameAndSchedule() },
    ).apply {
      onFocusGenerationChanged = {
        if (::surfaceView.isInitialized) {
          val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
          imm?.restartInput(surfaceView)
        }
      }
    }
  }

  fun navigateTo(destination: String): Boolean = backDispatcher.navigateTo(destination)

  fun openDocument(docId: String): Boolean = backDispatcher.openDocument(docId)

  fun readAutofillFormValues(): Map<String, String> =
    autofillController?.readFormValues() ?: emptyMap()

  fun registerAutofillField(
    autofillId: Int,
    kindCode: Int,
    left: Int,
    top: Int,
    right: Int,
    bottom: Int,
    masked: Boolean,
    valueLen: Int = 0,
  ): Boolean = autofillController?.registerField(
    autofillId,
    kindCode,
    left,
    top,
    right,
    bottom,
    masked,
    valueLen,
  ) ?: false

  fun focusAutofillField(autofillId: Int?) {
    documentBufferController.onAutofillFocusChanged(autofillId)
  }

  fun commitAutofillSession(): Boolean = documentBufferController.commitAutofillSession()

  fun cancelAutofillSession(): Boolean = documentBufferController.cancelAutofillSession()

  fun clearAutofillFields() {
    documentBufferController.clearAutofillFields()
  }
}

/**
 * Virtual view IDs and the accessibility focus of the shell's accessibility nodes. Each node ID
 * keeps one positive virtual view ID for the life of the view, so IDs stay the same when other
 * nodes come and go; IDs count up and never take `HOST_VIEW_ID` or `View.NO_ID`.
 */
internal class ShellAccessibilityViews(
  private val accessibilityEnabled: () -> Boolean = { true },
  private val sendEvent: (virtualViewId: Int, eventType: Int) -> Unit = { _, _ -> },
  private val readPublishCount: (Long) -> Long = { 0L },
  private val readJson: (Long) -> String? = { null },
) {
  private val virtualIdsByNodeId = HashMap<String, Int>()
  private var nextVirtualId = 1
  private var nodes: Map<Int, ShellAccessibilityNode> = emptyMap()
  private var lastHandle = 0L
  private var lastPublishCount = 0L

  /** Virtual view ID that holds accessibility focus, or `View.NO_ID`. */
  var focusedVirtualId: Int = View.NO_ID
    private set

  /** Refresh the virtual views after the shell publishes a new tree. */
  fun refresh(handle: Long): Boolean {
    if (!accessibilityEnabled()) return false
    val publishCount = if (handle == 0L) 0L else readPublishCount(handle)
    if (publishCount == 0L && lastPublishCount == 0L) return false
    if (handle == lastHandle && publishCount == lastPublishCount) return false
    val published = if (publishCount == 0L) emptyList() else {
      val json = readJson(handle) ?: return false
      ShellAccessibilityNode.parse(json)
    }
    update(published)
    lastHandle = handle
    lastPublishCount = publishCount
    return true
  }

  /** Replace the published nodes; focus on a node that left clears. */
  fun update(published: List<ShellAccessibilityNode>) {
    val next = LinkedHashMap<Int, ShellAccessibilityNode>()
    for (node in published) {
      next[virtualIdsByNodeId.getOrPut(node.id) { nextVirtualId++ }] = node
    }
    nodes = next
    if (focusedVirtualId !in nodes) {
      focusedVirtualId = View.NO_ID
    }
  }

  fun virtualIds(): Collection<Int> = nodes.keys

  fun virtualId(nodeId: String): Int? = virtualIdsByNodeId[nodeId]?.takeIf { it in nodes }

  fun node(virtualViewId: Int): ShellAccessibilityNode? = nodes[virtualViewId]

  /** Returns `true` when focus moved to `virtualViewId`. */
  fun focus(virtualViewId: Int, accept: (String) -> Boolean = { true }): Boolean {
    val node = nodes[virtualViewId] ?: return false
    if (focusedVirtualId == virtualViewId || !accept(node.id)) return false
    focusedVirtualId = virtualViewId
    return true
  }

  /** Returns `true` when `virtualViewId` held focus and lost it. */
  fun clearFocus(virtualViewId: Int): Boolean {
    if (focusedVirtualId != virtualViewId) return false
    focusedVirtualId = View.NO_ID
    return true
  }

  /**
   * Apply `ACTION_ACCESSIBILITY_FOCUS` or `ACTION_CLEAR_ACCESSIBILITY_FOCUS` to
   * `virtualViewId` and announce the change. Returns `true` when the focus changed.
   */
  fun performFocusAction(virtualViewId: Int, action: Int, accept: (String) -> Boolean = { true }): Boolean {
    val event = when (action) {
      AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS ->
        if (focus(virtualViewId, accept)) AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED else return false
      AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS ->
        if (clearFocus(virtualViewId)) AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED else return false
      else -> return false
    }
    announce(virtualViewId, event)
    return true
  }

  /** Send `eventType` for `virtualViewId` while an accessibility service runs. */
  fun announce(virtualViewId: Int, eventType: Int) {
    if (accessibilityEnabled()) sendEvent(virtualViewId, eventType)
  }
}

/** One shell accessibility node that `AffineSurfaceView` publishes as a virtual view, in dp. */
internal data class ShellAccessibilityNode(
  val id: String,
  val role: String,
  val name: String,
  val x: Float,
  val y: Float,
  val width: Float,
  val height: Float,
  val disabled: Boolean = false,
  val selected: Boolean = false,
  val checked: Boolean? = null,
  val value: String? = null,
  val expanded: Boolean? = null,
  val busy: Boolean = false,
) {
  val clickable: Boolean
    get() = !disabled && role in CLICKABLE_ROLES

  val className: String
    get() = when (role) {
      "button", "tab" -> "android.widget.Button"
      "textField" -> "android.widget.EditText"
      "heading", "status" -> "android.widget.TextView"
      else -> "android.view.View"
    }

  fun accessibilityText(sdk: Int): ShellAccessibilityText {
    val fieldValue = value.takeIf { role == "textField" }
    val hint = name.takeIf { sdk >= 26 && fieldValue != null }
    val text = when {
      fieldValue.isNullOrEmpty() -> name
      sdk >= 26 -> fieldValue
      else -> "$fieldValue, $name"
    }
    val states = listOfNotNull(
      value?.takeIf { role != "textField" && it.isNotEmpty() && it != name },
      expanded?.let { if (it) "Expanded" else "Collapsed" },
      "Busy".takeIf { busy },
    )
    val stateDescription = if (states.isEmpty()) null else {
      // TalkBack uses a custom state description in place of its check state speech.
      val checkState = checked?.let { if (it) "Checked" else "Not checked" }
      (states + listOfNotNull(checkState)).distinct().joinToString(", ")
    }
    return ShellAccessibilityText(
      text = text,
      contentDescription = name.takeIf { fieldValue == null },
      hint = hint,
      isShowingHintText = hint != null && fieldValue.isNullOrEmpty(),
      isEditable = role == "textField" && !disabled,
      stateDescription = stateDescription,
    )
  }

  companion object {
    private val CLICKABLE_ROLES = setOf("button", "link", "listItem", "tab", "textField")

    /** Visible nodes of the shell accessibility tree, in screen order. */
    fun parse(json: String): List<ShellAccessibilityNode> {
      val root = try {
        ShellAccessibilityJson(json).read()
      } catch (_: IllegalArgumentException) {
        return emptyList()
      }
      val nodes = (root["nodes"] as? Map<*, *>)?.values ?: return emptyList()
      return nodes.mapNotNull { raw ->
        val node = raw as? Map<*, *> ?: return@mapNotNull null
        val id = node["id"] as? String ?: return@mapNotNull null
        val role = node["role"] as? String ?: return@mapNotNull null
        val name = node["name"] as? String ?: return@mapNotNull null
        val bounds = node["bounds"] as? Map<*, *> ?: return@mapNotNull null
        val x = bounds["x"] as? Float ?: return@mapNotNull null
        val y = bounds["y"] as? Float ?: return@mapNotNull null
        val width = bounds["width"] as? Float ?: return@mapNotNull null
        val height = bounds["height"] as? Float ?: return@mapNotNull null
        if (name.isEmpty() || !x.isFinite() || !y.isFinite() ||
          !width.isFinite() || !height.isFinite() || width <= 0f || height <= 0f
        ) return@mapNotNull null
        val state = node["state"] as? Map<*, *>
        ShellAccessibilityNode(
          id, role, name, x, y, width, height,
          disabled = state?.get("disabled") == true,
          selected = state?.get("selected") == true,
          checked = state?.get("checked") as? Boolean,
          value = node["value"] as? String,
          expanded = state?.get("expanded") as? Boolean,
          busy = state?.get("busy") == true,
        )
      }.sortedWith(compareBy({ it.y }, { it.x }))
    }
  }
}

internal data class ShellAccessibilityText(
  val text: String,
  val contentDescription: String?,
  val hint: String?,
  val isShowingHintText: Boolean,
  val isEditable: Boolean,
  val stateDescription: String?,
)

/** Read the shell JSON in the app and in the JVM parity check. */
private class ShellAccessibilityJson(private val input: String) {
  private var offset = 0

  fun read(): Map<*, *> {
    val root = value(0)
    space()
    require(offset == input.length && root is Map<*, *>)
    return root
  }

  private fun value(depth: Int): Any? {
    require(depth < 64)
    space()
    return when (input.getOrNull(offset)) {
      '{' -> buildMap {
        offset++
        if (!take('}')) {
          do {
            require(take('"'))
            val key = string()
            require(take(':'))
            put(key, value(depth + 1))
          } while (take(','))
          require(take('}'))
        }
      }
      '[' -> buildList {
        offset++
        if (!take(']')) {
          do {
            add(value(depth + 1))
          } while (take(','))
          require(take(']'))
        }
      }
      '"' -> {
        offset++
        string()
      }
      't' -> literal("true", true)
      'f' -> literal("false", false)
      'n' -> literal("null", null)
      else -> {
        val number = requireNotNull(NUMBER.matchAt(input, offset))
        offset += number.value.length
        number.value.toFloat()
      }
    }
  }

  private fun string(): String = buildString {
    while (offset < input.length) {
      val ch = input[offset++]
      if (ch == '"') return@buildString
      require(ch >= ' ')
      if (ch != '\\') {
        append(ch)
        continue
      }
      append(when (input.getOrNull(offset++)) {
        '"', '\\', '/' -> input[offset - 1]
        'b' -> '\b'
        'f' -> '\u000c'
        'n' -> '\n'
        'r' -> '\r'
        't' -> '\t'
        'u' -> {
          require(offset + 4 <= input.length)
          val hex = input.substring(offset, offset + 4)
          require(hex.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' })
          offset += 4
          hex.toInt(16).toChar()
        }
        else -> throw IllegalArgumentException()
      })
    }
    throw IllegalArgumentException()
  }

  private fun literal(token: String, value: Boolean?): Boolean? {
    require(input.startsWith(token, offset))
    offset += token.length
    return value
  }

  private fun take(ch: Char): Boolean {
    space()
    if (input.getOrNull(offset) != ch) return false
    offset++
    return true
  }

  private fun space() {
    while (input.getOrNull(offset) in JSON_WHITESPACE) offset++
  }

  companion object {
    private val JSON_WHITESPACE = setOf(' ', '\t', '\r', '\n')
    private val NUMBER = Regex("-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")
  }
}

/** The system photo, camera, and document activities deliver a single URI. */
@Suppress("DEPRECATION")
private class ShellMediaPicker(
  private val activity: Activity,
  private val deliver: (Int, String, String, ByteArray) -> Unit,
) {
  private var request = 0
  private var cameraFile: java.io.File? = null

  fun open(next: Int) {
    if (request != 0) {
      deliver(next, "", "", ByteArray(0))
      return
    }
    request = next
    if (next and 3 == 2) {
      launch(documentIntent("*/*"))
    } else if (activity.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_CAMERA_ANY)) {
      android.app.AlertDialog.Builder(activity)
        .setTitle("Add image")
        .setItems(arrayOf("Photo Library", "Camera")) { _, index ->
          if (index == 0) openLibrary() else openCamera()
        }
        .setNegativeButton(android.R.string.cancel) { _, _ -> finish() }
        .setOnCancelListener { finish() }
        .show()
    } else {
      openLibrary()
    }
  }

  private fun documentIntent(mime: String) = Intent(Intent.ACTION_OPEN_DOCUMENT)
    .addCategory(Intent.CATEGORY_OPENABLE)
    .setType(mime)

  private fun openLibrary() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      try {
        activity.startActivityForResult(
          Intent(android.provider.MediaStore.ACTION_PICK_IMAGES).setType("image/*"), RESULT,
        )
        return
      } catch (_: android.content.ActivityNotFoundException) {
        // Older devices use the system document picker.
      } catch (_: SecurityException) {
        finish()
        return
      }
    }
    launch(documentIntent("image/*"))
  }

  private fun openCamera() {
    val file = runCatching {
      java.io.File.createTempFile("capture-", ".jpg", activity.cacheDir)
    }.getOrNull()
    if (file == null) {
      finish()
      return
    }
    cameraFile = file
    val uri = Uri.Builder().scheme("content").authority(activity.packageName + ".capture")
      .appendPath(file.name).build()
    launch(Intent(android.provider.MediaStore.ACTION_IMAGE_CAPTURE)
      .putExtra(android.provider.MediaStore.EXTRA_OUTPUT, uri)
      .apply {
        clipData = android.content.ClipData.newRawUri("Camera", uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
      })
  }

  private fun launch(intent: Intent) {
    try {
      activity.startActivityForResult(intent, RESULT)
    } catch (_: android.content.ActivityNotFoundException) {
      finish()
    } catch (_: SecurityException) {
      finish()
    }
  }

  fun onResult(code: Int, result: Int, data: Intent?): Boolean {
    if (code != RESULT) return false
    val file = cameraFile
    cameraFile = null
    val uri = data?.data
    if (request == 0 || result != Activity.RESULT_OK || (file == null && uri == null)) {
      file?.delete()
      finish()
      return true
    }
    val completed = request
    Thread {
      val picked = runCatching {
        if (file != null) {
          Triple("Camera.jpg", "image/jpeg", file.inputStream().use(::boundedRead))
        } else if (uri != null) {
          val resolver = activity.contentResolver
          val name = resolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { if (it.moveToFirst()) it.getString(0) else null }.orEmpty()
          val mime = resolver.getType(uri).orEmpty()
          Triple(name, mime, resolver.openInputStream(uri)?.use(::boundedRead) ?: ByteArray(0))
        } else null
      }.getOrNull()
      file?.delete()
      activity.runOnUiThread {
        if (request == completed) {
          if (picked == null || picked.third.isEmpty()) finish()
          else finish(picked.first, picked.second, picked.third)
        }
      }
    }.start()
    return true
  }

  private fun boundedRead(stream: java.io.InputStream): ByteArray {
    val out = java.io.ByteArrayOutputStream()
    val chunk = ByteArray(64 * 1024)
    while (true) {
      val count = stream.read(chunk)
      if (count < 0) return out.toByteArray()
      if (count > LIMIT - out.size()) return ByteArray(0)
      out.write(chunk, 0, count)
    }
  }

  private fun finish(name: String = "", mime: String = "", bytes: ByteArray = ByteArray(0)) {
    cameraFile?.delete()
    cameraFile = null
    val completed = request
    request = 0
    if (completed != 0) deliver(completed, name, mime, bytes)
  }

  companion object {
    private const val RESULT = 1411
    private const val LIMIT = 32 * 1024 * 1024
  }
}

/** Grants the camera app access to a capture file in the private cache. */
class CaptureProvider : android.content.ContentProvider() {
  override fun onCreate() = true

  override fun openFile(uri: Uri, mode: String): android.os.ParcelFileDescriptor {
    val name = uri.pathSegments.singleOrNull()
    if (name == null || !name.matches(Regex("capture-[0-9]+[.]jpg"))) {
      throw java.io.FileNotFoundException()
    }
    val file = java.io.File(context?.cacheDir ?: throw java.io.FileNotFoundException(), name)
    if (!file.isFile) throw java.io.FileNotFoundException()
    val flags = when (mode) {
      "r" -> android.os.ParcelFileDescriptor.MODE_READ_ONLY
      "rw" -> android.os.ParcelFileDescriptor.MODE_READ_WRITE
      "w", "wt", "rwt" ->
        android.os.ParcelFileDescriptor.MODE_READ_WRITE or android.os.ParcelFileDescriptor.MODE_TRUNCATE
      else -> throw java.io.FileNotFoundException()
    }
    return android.os.ParcelFileDescriptor.open(file, flags)
  }

  override fun getType(uri: Uri) = "image/jpeg"
  override fun query(
    uri: Uri, projection: Array<out String>?, selection: String?,
    selectionArgs: Array<out String>?, sortOrder: String?,
  ): android.database.Cursor? = null
  override fun insert(uri: Uri, values: android.content.ContentValues?): Uri? = null
  override fun update(
    uri: Uri, values: android.content.ContentValues?, selection: String?, selectionArgs: Array<out String>?,
  ) = 0
  override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
}
