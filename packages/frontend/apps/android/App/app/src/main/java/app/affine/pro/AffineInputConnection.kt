package app.affine.pro

import android.view.KeyEvent
import android.view.inputmethod.ExtractedText
import android.view.inputmethod.ExtractedTextRequest
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper

internal class AffineInputConnection(
    target: InputConnection,
    private val state: AndroidImeState,
    private val dispatchDeleteBackward: () -> Unit,
    private val dispatchDeleteForward: () -> Unit,
) : InputConnectionWrapper(target, true) {
    private var handledClearRequestGeneration = state.clearRequestGeneration
    private var composingText = ""
    private var isComposingTextActive = false
    private var isCompositionInEditor = false
    private var isConsumingDeleteKeyEvent = false

    private val replay = ImeReplayController(
        deleteBefore = { length -> super.deleteSurroundingText(length, 0) },
        recordDeleteIntent = { recordDeleteIntent() },
        hasRecentDeleteIntent = { currentTime -> hasRecentDeleteIntent(currentTime) },
    )

    override fun setComposingRegion(start: Int, end: Int): Boolean {
        consumeClearRequest()
        if (isCompositionInEditor) return super.setComposingRegion(start, end)
        val region = getRegionSnapshot(start, end)

        val nextComposingText = replay.updateComposingRegion(
            region.text,
            composingText,
            isComposingTextActive,
            regionStart = region.start,
            cursor = region.cursor,
        )
        if (nextComposingText != null) {
            composingText = nextComposingText
            isComposingTextActive = nextComposingText.isNotEmpty()
        }

        // Keep the native composing region untouched so IME autocorrect replay stays in the
        // explicit replay state machine instead of being applied twice by the platform.
        return true
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
        consumeClearRequest()
        // CJK keyboards abandon a composition the editor does not hold, so pass it through
        // until it ends.
        if (isCompositionInEditor || isCjkComposingText(text)) {
            resetComposingText()
            replay.clearExternalRegion()
            isCompositionInEditor = true
            return super.setComposingText(text, newCursorPosition)
        }
        val nextText = text?.toString() ?: ""

        // Past the replay window the heuristics below would drop a region and insert nextText
        // after it. HeliBoard re-marks a word after a paragraph merge and then shrinks it on
        // backspace with setComposingText, so replace the region instead.
        if (
            !isComposingTextActive &&
                replay.isExternalRegionPastReplayWindow() &&
                adoptExternalRegionAtCursor()
        ) {
            return applyComposingText(nextText)
        }

        if (replay.shouldAdoptExternalRegionForReplacement(nextText)) {
            replay.clearDroppingReplay()
        }

        if (replay.shouldDropExternalReplay(nextText)) {
            replay.markDroppingReplay()
            replay.deleteForShrinkingExternalReplay(nextText.length)
            return true
        }

        val adoptedText = replay.adoptExternalRegionAsComposingTextIfNeeded(nextText)
        if (adoptedText != null) {
            composingText = adoptedText
            isComposingTextActive = adoptedText.isNotEmpty()
        }
        replay.clearExternalRegion()
        return applyComposingText(nextText)
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        consumeClearRequest()
        if (isCompositionInEditor) {
            resetComposingText()
            return super.commitText(text, newCursorPosition)
        }
        val committedText = text?.toString() ?: ""

        if (
            replay.shouldDeleteExternalRegionOnEmptyCommit(
                committedText,
                isComposingTextActive,
            )
        ) {
            replay.deleteRemainingExternalReplayText()
            replay.clearExternalRegion()
            return true
        }

        if (replay.isDroppingReplay) {
            if (
                committedText.isEmpty() ||
                    committedText == replay.currentExternalRegionText
            ) {
                if (committedText.isEmpty()) {
                    replay.deleteRemainingExternalReplayTextAfterShrink()
                }
                return true
            }
            replay.clearExternalRegion()
        }

        // A commit after setComposingRegion replaces that region. Separators keep their append
        // semantics, as they do for an active composition below.
        if (
            !isComposingTextActive &&
                !isWordBoundaryCommit(committedText) &&
                adoptExternalRegionAtCursor()
        ) {
            // HeliBoard deletes the last letter of a word with an empty commit.
            if (committedText.isEmpty()) {
                val result = applyComposingText(committedText, newCursorPosition)
                resetComposingText()
                return result
            }
        }

        if (isComposingTextActive && committedText.isNotEmpty()) {
            if (isWordBoundaryCommit(committedText)) {
                resetComposingText()
                replay.clearExternalRegion()
                return super.commitText(text, newCursorPosition)
            }

            val result = applyComposingText(committedText, newCursorPosition)
            resetComposingText()
            return result
        }

        if (committedText.isNotEmpty()) {
            replay.clearExternalRegion()
        }

        return super.commitText(text, newCursorPosition)
    }

    override fun finishComposingText(): Boolean {
        consumeClearRequest()
        resetComposingText()
        replay.clearExternalRegion()
        return super.finishComposingText()
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        consumeClearRequest()
        recordDeleteIntent(beforeLength, afterLength)
        if (replay.shouldDropNativeDeleteAfterSyntheticExternalDelete(beforeLength, afterLength)) {
            replay.clearExternalRegion()
            return true
        }
        replay.clearExternalRegion()
        if (dispatchSurroundingDeleteAtBoundary(beforeLength, afterLength)) return true
        if (isComposingTextActive && beforeLength > 0) {
            trimComposingTail(beforeLength, codePoints = false)
        }
        return super.deleteSurroundingText(beforeLength, afterLength)
    }

    override fun deleteSurroundingTextInCodePoints(
        beforeLength: Int,
        afterLength: Int,
    ): Boolean {
        consumeClearRequest()
        recordDeleteIntent(beforeLength, afterLength)
        if (replay.shouldDropNativeDeleteAfterSyntheticExternalDelete(beforeLength, afterLength)) {
            replay.clearExternalRegion()
            return true
        }
        replay.clearExternalRegion()
        if (dispatchSurroundingDeleteAtBoundary(beforeLength, afterLength)) return true
        if (isComposingTextActive && beforeLength > 0) {
            trimComposingTail(beforeLength, codePoints = true)
        }
        return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
    }

    private fun dispatchSurroundingDeleteAtBoundary(beforeLength: Int, afterLength: Int): Boolean {
        val inputType = surroundingDeleteAtBoundary(
            beforeLength,
            afterLength,
            editorFocused = state.editorFocused,
            composing = isComposingTextActive,
            textBeforeCursor = { super.getTextBeforeCursor(1, 0) },
            textAfterCursor = { super.getTextAfterCursor(1, 0) },
            hasSelection = { super.getSelectedText(0)?.isNotEmpty() == true },
        )
        when (inputType) {
            AndroidImeInputType.BACKWARD_DELETE -> dispatchDeleteBackward()
            AndroidImeInputType.FORWARD_DELETE -> dispatchDeleteForward()
            null -> return false
        }
        return true
    }

    override fun setSelection(start: Int, end: Int): Boolean {
        consumeClearRequest()
        replay.clearExternalRegion()
        resetComposingText()
        return super.setSelection(start, end)
    }

    override fun performEditorAction(editorAction: Int): Boolean {
        consumeClearRequest()
        resetComposingText()
        replay.clearExternalRegion()
        return super.performEditorAction(editorAction)
    }

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        val isDeleteActionDown =
            event.action == KeyEvent.ACTION_DOWN &&
                (event.keyCode == KeyEvent.KEYCODE_DEL ||
                    event.keyCode == KeyEvent.KEYCODE_FORWARD_DEL)
        consumeClearRequest(skipNativeFinish = isDeleteActionDown)

        if (event.keyCode == KeyEvent.KEYCODE_DEL) {
            if (!state.editorFocused && !isConsumingDeleteKeyEvent) {
                return super.sendKeyEvent(event)
            }
            if (event.action == KeyEvent.ACTION_DOWN) {
                recordDeleteIntent()
                dispatchDeleteBackward()
                isConsumingDeleteKeyEvent = true
                return true
            }
            if (event.action == KeyEvent.ACTION_UP && isConsumingDeleteKeyEvent) {
                isConsumingDeleteKeyEvent = false
                return true
            }
        }

        if (event.keyCode == KeyEvent.KEYCODE_FORWARD_DEL) {
            if (!state.editorFocused && !isConsumingDeleteKeyEvent) {
                return super.sendKeyEvent(event)
            }
            if (event.action == KeyEvent.ACTION_DOWN) {
                recordDeleteIntent()
                dispatchDeleteForward()
                isConsumingDeleteKeyEvent = true
                return true
            }
            if (event.action == KeyEvent.ACTION_UP && isConsumingDeleteKeyEvent) {
                isConsumingDeleteKeyEvent = false
                return true
            }
        }

        if (
            event.action == KeyEvent.ACTION_DOWN &&
                (event.keyCode == KeyEvent.KEYCODE_SPACE ||
                    event.keyCode == KeyEvent.KEYCODE_ENTER)
        ) {
            resetComposingText()
            replay.clearExternalRegion()
        }
        return super.sendKeyEvent(event)
    }

    // Adopts the region from setComposingRegion as the composing text. Composing text ends at
    // the cursor, so a cursor inside the region is first moved to its end.
    private fun adoptExternalRegionAtCursor(): Boolean {
        val region = replay.externalRegionAtCursor(
            cursor = ::getCursor,
            textBeforeCursor = { length -> super.getTextBeforeCursor(length, 0) },
            textAfterCursor = { length -> super.getTextAfterCursor(length, 0) },
        ) ?: return false
        if (region.cursor != region.end && !super.setSelection(region.end, region.end)) {
            return false
        }

        composingText = region.text
        isComposingTextActive = true
        replay.clearExternalRegion()
        return true
    }

    private fun applyComposingText(nextText: String, newCursorPosition: Int = 1): Boolean {
        val previousText = composingText
        // Only a commit carries a cursor position, and the common prefix is left in place,
        // so a replacement asking for anything but the default is re-committed whole.
        val prefixLength =
            if (newCursorPosition == 1) commonPrefixLength(previousText, nextText) else 0
        val deleteCount = previousText.length - prefixLength
        val insertText = nextText.substring(prefixLength)

        if (deleteCount > 0 && !super.deleteSurroundingText(deleteCount, 0)) {
            // Nothing was removed, so the composing text still describes the editor.
            return false
        }
        // Until the insertion succeeds the editor holds the common prefix alone.
        composingText = nextText.substring(0, prefixLength)
        isComposingTextActive = composingText.isNotEmpty()

        if (insertText.isNotEmpty() && !super.commitText(insertText, newCursorPosition)) {
            return false
        }

        composingText = nextText
        isComposingTextActive = nextText.isNotEmpty()
        return true
    }

    private fun trimComposingTail(beforeLength: Int, codePoints: Boolean) {
        val length =
            if (codePoints) {
                beforeLength.coerceAtMost(composingText.codePointCount(0, composingText.length))
            } else {
                beforeLength.coerceAtMost(composingText.length)
            }
        composingText =
            if (codePoints) {
                val end = composingText.offsetByCodePoints(composingText.length, -length)
                composingText.substring(0, end)
            } else {
                composingText.dropLast(length)
            }
        if (composingText.isEmpty()) {
            resetComposingText()
        }
    }

    private fun resetComposingText() {
        composingText = ""
        isComposingTextActive = false
        isCompositionInEditor = false
    }

    private fun consumeClearRequest(skipNativeFinish: Boolean = false) {
        val clearRequestGeneration = state.clearRequestGeneration
        if (
            clearRequestGeneration == 0L ||
                clearRequestGeneration == handledClearRequestGeneration
        ) {
            return
        }

        handledClearRequestGeneration = clearRequestGeneration
        resetComposingText()
        replay.clearExternalRegion()
        if (skipNativeFinish) {
            return
        }
        super.finishComposingText()
    }

    private class RegionSnapshot(val text: String, val start: Int, val cursor: Int)

    private fun getRegionSnapshot(start: Int, end: Int): RegionSnapshot {
        val empty = RegionSnapshot("", ImeReplayController.NO_CURSOR, ImeReplayController.NO_CURSOR)
        if (start < 0 || end <= start) return empty

        val extractedText = getExtractedTextOrNull() ?: return empty
        val text = extractedText.text?.toString().orEmpty()
        val localStart = start - extractedText.startOffset
        val localEnd = end - extractedText.startOffset
        if (localStart < 0 || localEnd > text.length) return empty

        return RegionSnapshot(text.substring(localStart, localEnd), start, getCursor(extractedText))
    }

    private fun getCursor(): Int {
        val extractedText = getExtractedTextOrNull() ?: return ImeReplayController.NO_CURSOR
        return getCursor(extractedText)
    }

    private fun getCursor(extractedText: ExtractedText): Int {
        if (extractedText.selectionStart != extractedText.selectionEnd) {
            return ImeReplayController.NO_CURSOR
        }
        return extractedText.startOffset + extractedText.selectionEnd
    }

    private fun getExtractedTextOrNull(): ExtractedText? {
        return try {
            getExtractedText(ExtractedTextRequest(), 0)
        } catch (_: Exception) {
            null
        }
    }

    private fun recordDeleteIntent(beforeLength: Int, afterLength: Int) {
        if (beforeLength <= 0 || afterLength != 0) return
        recordDeleteIntent()
    }

    private fun recordDeleteIntent() {
        state.lastDeleteIntentAtMs = android.os.SystemClock.uptimeMillis()
    }

    private fun hasRecentDeleteIntent(currentTime: Long): Boolean {
        return currentTime - state.lastDeleteIntentAtMs <= IME_REPLAY_DELETE_WINDOW_MS
    }

    private fun isWordBoundaryCommit(text: String): Boolean {
        return text == " " || text == "\n"
    }

    private fun commonPrefixLength(left: String, right: String): Int {
        val maxLength = minOf(left.length, right.length)
        for (index in 0 until maxLength) {
            if (left[index] != right[index]) {
                return snapToCodePointBoundary(left, index)
            }
        }
        return snapToCodePointBoundary(left, maxLength)
    }

    private fun snapToCodePointBoundary(text: String, index: Int): Int {
        return if (
            index > 0 &&
                index < text.length &&
                Character.isHighSurrogate(text[index - 1]) &&
                Character.isLowSurrogate(text[index])
        ) {
            index - 1
        } else {
            index
        }
    }
}

private val FULLWIDTH_FORMS = Character.UnicodeBlock.HALFWIDTH_AND_FULLWIDTH_FORMS

private val CJK_SCRIPTS = setOf(
    Character.UnicodeScript.HAN,
    Character.UnicodeScript.HIRAGANA,
    Character.UnicodeScript.KATAKANA,
    Character.UnicodeScript.HANGUL,
    Character.UnicodeScript.BOPOMOFO,
)

// Gboard and FUTO compose romaji as fullwidth letters.
internal fun isCjkComposingText(text: CharSequence?): Boolean {
    if (text == null) return false
    var i = 0
    while (i < text.length) {
        val codePoint = Character.codePointAt(text, i)
        if (
            Character.UnicodeScript.of(codePoint) in CJK_SCRIPTS ||
                Character.UnicodeBlock.of(codePoint) == FULLWIDTH_FORMS
        ) {
            return true
        }
        i += Character.charCount(codePoint)
    }
    return false
}
