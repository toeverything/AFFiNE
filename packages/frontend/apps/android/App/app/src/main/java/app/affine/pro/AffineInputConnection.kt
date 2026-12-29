package app.affine.pro

import android.view.KeyEvent
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.TextAttribute
import androidx.annotation.RequiresApi

internal class AffineInputConnection(
    target: InputConnection,
    private val editorFocused: () -> Boolean,
    private val dispatchDelete: (AndroidImeInputType) -> Unit,
) : InputConnectionWrapper(target, false) {
    private var consumedDeleteKey = KeyEvent.KEYCODE_UNKNOWN

    // WebView owns the text and the composing span. A delayed restart must leave a new span intact.
    @Volatile
    var composing = false
        private set

    // Blink can report the previous end after the keyboard has started the next span.
    private var generation = 0L
    private var webViewGeneration = 0L

    @Synchronized
    private fun track(success: Boolean, active: Boolean): Boolean {
        if (!success) return false
        if (active && !composing) generation++
        composing = active
        return true
    }

    override fun setComposingRegion(start: Int, end: Int) =
        track(super.setComposingRegion(start, end), start != end)

    @RequiresApi(33)
    override fun setComposingRegion(start: Int, end: Int, textAttribute: TextAttribute?) =
        track(super.setComposingRegion(start, end, textAttribute), start != end)

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int) =
        track(super.setComposingText(text, newCursorPosition), !text.isNullOrEmpty())

    @RequiresApi(33)
    override fun setComposingText(
        text: CharSequence,
        newCursorPosition: Int,
        textAttribute: TextAttribute?,
    ) = track(super.setComposingText(text, newCursorPosition, textAttribute), text.isNotEmpty())

    override fun finishComposingText() = track(super.finishComposingText(), false)

    @Synchronized
    fun onCompositionStart() {
        // More than one keyboard batch can precede the first DOM event.
        if (webViewGeneration < generation) webViewGeneration++
    }

    @Synchronized
    fun onCompositionEnd() {
        if (composing && webViewGeneration == generation) composing = false
    }

    @Synchronized
    fun onEditorBlurred() {
        composing = false
        webViewGeneration = generation
    }

    @RequiresApi(34)
    override fun replaceText(
        start: Int,
        end: Int,
        text: CharSequence,
        newCursorPosition: Int,
        textAttribute: TextAttribute?,
    ) = track(super.replaceText(start, end, text, newCursorPosition, textAttribute), false)

    override fun commitText(text: CharSequence?, newCursorPosition: Int) =
        track(super.commitText(text, newCursorPosition), false)

    @RequiresApi(33)
    override fun commitText(
        text: CharSequence,
        newCursorPosition: Int,
        textAttribute: TextAttribute?,
    ) = track(super.commitText(text, newCursorPosition, textAttribute), false)

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int) =
        dispatchSurroundingDeleteAtBoundary(beforeLength, afterLength) ||
            super.deleteSurroundingText(beforeLength, afterLength)

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int) =
        dispatchSurroundingDeleteAtBoundary(beforeLength, afterLength) ||
            super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)

    private fun dispatchSurroundingDeleteAtBoundary(beforeLength: Int, afterLength: Int): Boolean {
        val inputType = surroundingDeleteAtBoundary(
            beforeLength,
            afterLength,
            editorFocused = editorFocused(),
            composing = composing,
            textBeforeCursor = { super.getTextBeforeCursor(1, 0) },
            textAfterCursor = { super.getTextAfterCursor(1, 0) },
            hasSelection = { super.getSelectedText(0)?.isNotEmpty() == true },
        ) ?: return false
        dispatchDelete(inputType)
        return true
    }

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        val direction = when (event.keyCode) {
            KeyEvent.KEYCODE_DEL -> AndroidImeInputType.BACKWARD_DELETE
            KeyEvent.KEYCODE_FORWARD_DEL -> AndroidImeInputType.FORWARD_DELETE
            else -> return super.sendKeyEvent(event)
        }
        if (event.action == KeyEvent.ACTION_UP && consumedDeleteKey == event.keyCode) {
            consumedDeleteKey = KeyEvent.KEYCODE_UNKNOWN
            return true
        }
        if (event.action == KeyEvent.ACTION_DOWN && editorFocused() && !composing) {
            consumedDeleteKey = event.keyCode
            dispatchDelete(direction)
            return true
        }
        return super.sendKeyEvent(event)
    }
}
