package app.affine.pro

import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnectionWrapper
import android.widget.EditText
import androidx.test.annotation.UiThreadTest
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AffineInputConnectionTest {
    private val field by lazy { EditText(ApplicationProvider.getApplicationContext()) }
    private var focused = true
    private val deletes = mutableListOf<AndroidImeInputType>()

    private fun connection() = AffineInputConnection(
        field.onCreateInputConnection(EditorInfo())!!,
        { focused },
        { deletes.add(it) },
    )

    private fun bridge(input: AffineInputConnection, trusted: () -> Boolean = { true }) =
        AffineImeBridge(
            isTrustedPage = trusted,
            requestRestartInput = { error("Unexpected restart") },
            inputConnection = { input },
            onEditorFocusedChanged = { focused = it },
        )

    @Test
    @UiThreadTest
    fun preeditKeepsItsSpanUntilTheKeyboardCommitsOrClearsIt() {
        val cases = listOf(
            Triple("ni", "你", "你好"),
            Triple("k", "か", "蚊"),
            Triple("ｎ", "に", "日本"),
            Triple("ㅎ", "하", "한"),
            Triple("wo", "woe", "word"),
            Triple("w", "w", ""),
        )
        for ((first, next, result) in cases) {
            field.setText("")
            val input = connection()
            for (text in listOf(first, next)) {
                assertTrue(input.setComposingText(text, 1))
                assertEquals(text, field.text.toString())
                assertEquals(0, BaseInputConnection.getComposingSpanStart(field.text))
                assertEquals(text.length, BaseInputConnection.getComposingSpanEnd(field.text))
            }
            assertTrue(input.commitText(result, 1))
            assertEquals(result, field.text.toString())
            assertEquals(-1, BaseInputConnection.getComposingSpanStart(field.text))
        }
    }

    @Test
    @UiThreadTest
    fun replacingAnExistingWordUsesItsSpanAndTheRequestedCursorPosition() {
        for (cursor in listOf(4, 7, 9)) {
            for (position in listOf(0, 1)) {
                field.setText("say Quick!")
                field.setSelection(cursor)
                val input = connection()
                assertTrue(input.setComposingRegion(4, 9))
                assertTrue(input.setComposingText("Quickly", position))
                assertEquals("say Quickly!", field.text.toString())
                assertEquals(if (position == 0) 4 else 11, field.selectionStart)
                input.setSelection(6, 6)
                assertTrue(input.commitText("Quicker", position))
                assertEquals("say Quicker!", field.text.toString())
                assertEquals(if (position == 0) 4 else 11, field.selectionStart)
            }
        }
    }

    @Test
    @UiThreadTest
    fun commitTextReplacesTheWholeMarkedWordEvenForASeparator() {
        for (candidate in listOf(" ", "\n", "", "空白")) {
            field.setText("くうはく")
            field.setSelection(field.length())
            val input = connection()
            assertTrue(input.setComposingRegion(0, field.length()))
            assertTrue(input.commitText(candidate, 1))
            assertEquals(candidate, field.text.toString())
            assertFalse(input.composing)
        }
    }

    @Test
    @UiThreadTest
    fun aFailedCommitLeavesTheCompositionActive() {
        val target = object : InputConnectionWrapper(field.onCreateInputConnection(EditorInfo()), false) {
            override fun commitText(text: CharSequence?, newCursorPosition: Int) = false
        }
        val input = AffineInputConnection(target, { focused }) {}
        assertTrue(input.setComposingText("ni", 1))
        assertFalse(input.commitText("你", 1))
        assertTrue(input.composing)
        assertEquals("ni", field.text.toString())
    }

    @Test
    @UiThreadTest
    fun surroundingDeleteAndBackspaceStayInWebViewDuringComposition() {
        val input = connection()
        input.setComposingText("ni", 0)
        input.deleteSurroundingText(1, 0)
        input.deleteSurroundingTextInCodePoints(1, 0)
        input.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))
        assertTrue(deletes.isEmpty())
    }

    @Test
    @UiThreadTest
    fun aLateEndDoesNotInterruptTheNextMarkedWord() {
        field.setText("ab")
        val input = connection()
        val bridge = bridge(input)
        assertTrue(input.setComposingRegion(0, 1))
        bridge.onCompositionStart()
        assertTrue(input.finishComposingText())
        assertTrue(input.setComposingRegion(0, 2))
        bridge.onCompositionEnd()
        assertTrue(input.composing)
        input.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))
        assertTrue(deletes.isEmpty())
        bridge.onCompositionStart()
        bridge.onCompositionEnd()
        assertFalse(input.composing)
    }

    @Test
    @UiThreadTest
    fun twoDelayedWebViewStartsMatchConsecutiveKeyboardCompositions() {
        val input = connection()
        val bridge = bridge(input)
        assertTrue(input.setComposingText("きょう", 1))
        assertTrue(input.setComposingText("きょうは", 1))
        assertTrue(input.commitText("今日は", 1))
        assertTrue(input.setComposingText("いいてんき", 1))
        bridge.onCompositionStart()
        bridge.onCompositionEnd()
        assertTrue(input.composing)
        bridge.onCompositionStart()
        bridge.onCompositionEnd()
        assertFalse(input.composing)
    }

    @Test
    @UiThreadTest
    fun aTrustedWebViewEndOrBlurRestoresBoundaryDeleteWithoutRestartingInput() {
        val input = connection()
        var trusted = false
        val bridge = bridge(input) { trusted }
        assertTrue(input.setComposingText("n", 0))
        bridge.onCompositionStart()
        trusted = true
        bridge.onCompositionEnd()
        assertTrue(input.composing)
        bridge.onCompositionStart()
        trusted = false
        bridge.onCompositionEnd()
        assertTrue(input.composing)
        trusted = true
        bridge.onCompositionEnd()
        assertFalse(input.composing)
        input.deleteSurroundingText(1, 0)
        assertEquals(listOf(AndroidImeInputType.BACKWARD_DELETE), deletes)
        assertTrue(input.setComposingRegion(0, 1))
        bridge.setEditorFocused(false)
        assertFalse(input.composing)
        assertFalse(focused)
        bridge.setEditorFocused(true)
        assertTrue(input.setComposingRegion(0, 1))
        bridge.onCompositionStart()
        bridge.onCompositionEnd()
        assertFalse(input.composing)
    }

    @Test
    @UiThreadTest
    fun codePointDeleteAtTheStartDispatchesBackspace() {
        val input = connection()
        input.deleteSurroundingTextInCodePoints(1, 0)
        assertEquals(listOf(AndroidImeInputType.BACKWARD_DELETE), deletes)
    }

    @Test
    @UiThreadTest
    fun forwardDeleteConsumesKeyUpAfterFocusMoves() {
        val input = connection()
        assertTrue(input.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_FORWARD_DEL)))
        focused = false
        assertTrue(input.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_FORWARD_DEL)))
        assertEquals(listOf(AndroidImeInputType.FORWARD_DELETE), deletes)
    }

    @Test
    @UiThreadTest
    fun aRestoredWordCanShrinkAfterADeleteAndAcceptACorrection() {
        field.setText("say woed!")
        field.setSelection(9)
        val input = connection()
        assertTrue(input.deleteSurroundingText(1, 0))
        assertTrue(input.setComposingRegion(4, 8))
        assertTrue(input.setComposingText("woe", 1))
        assertEquals("say woe", field.text.toString())
        assertTrue(input.commitText("word", 1))
        assertEquals("say word", field.text.toString())
        assertEquals(8, field.selectionStart)
    }

    @Test
    @UiThreadTest
    @SdkSuppress(minSdkVersion = 34)
    fun replaceTextEndsCompositionAndReplacesTheRequestedRange() {
        field.setText("say teh")
        val input = connection()
        assertTrue(input.setComposingRegion(4, 7))
        assertTrue(input.composing)
        assertTrue(input.replaceText(4, 7, "the", 1, null))
        assertFalse(input.composing)
        assertEquals("say the", field.text.toString())
        assertEquals(7, field.selectionStart)
    }

    @Test
    @UiThreadTest
    @SdkSuppress(minSdkVersion = 33)
    fun textAttributeCallsTrackTheSameComposition() {
        field.setText("ab")
        field.setSelection(2)
        val input = connection()
        val attribute = android.view.inputmethod.TextAttribute.Builder().build()
        assertTrue(input.setComposingRegion(0, 1, attribute))
        assertTrue(input.composing)
        assertTrue(input.setComposingText("ni", 0, attribute))
        assertEquals("nib", field.text.toString())
        assertEquals(0, field.selectionStart)
        assertTrue(input.commitText("你", 1, attribute))
        assertEquals("你b", field.text.toString())
        assertEquals(1, field.selectionStart)
        assertFalse(input.composing)
    }
}
