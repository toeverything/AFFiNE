package app.affine.pro

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ImeReplayControllerTest {
    private var clock = 1_000L

    private fun controller() = ImeReplayController(
        deleteBefore = {},
        recordDeleteIntent = {},
        hasRecentDeleteIntent = { false },
        now = { clock },
    )

    private fun textBefore(editorText: String): (Int) -> CharSequence? = { length ->
        editorText.takeLast(length)
    }

    private fun ImeReplayController.regionAt(cursor: Int, editorText: String) =
        externalRegionForCommit({ cursor }, textBefore(editorText))

    // HeliBoard after every keystroke: finishComposingText(), then setComposingRegion over the
    // word typed so far. On space it sends commitText(word), on autocorrect commitText(fix),
    // and on backspacing the last letter commitText(""), each meant to replace that region.
    private fun ImeReplayController.markWord(word: String, endCursor: Int) {
        assertNull(
            updateComposingRegion(
                regionText = word,
                composingText = "",
                isComposingTextActive = false,
                regionEndCursor = endCursor,
            ),
        )
    }

    @Test
    fun regionEndingAtTheCursorIsAdoptedForTheNextCommit() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        assertEquals("quick", replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionStaysValidWhileTheUserPauses() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)
        clock += 10_000L

        assertEquals("quick", replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionThatDidNotEndAtTheCursorIsNotAdopted() {
        val replay = controller()
        replay.markWord("quick", endCursor = ImeReplayController.NO_CURSOR)

        assertNull(replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionIsNotAdoptedOnceTheCursorMoved() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        // The same word elsewhere in the text must not be replaced.
        assertNull(replay.regionAt(19, "the quick and quick"))
        assertNull(replay.regionAt(ImeReplayController.NO_CURSOR, "the quick"))
    }

    @Test
    fun regionIsNotAdoptedOnceTheTextBeforeTheCursorChanged() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        assertNull(replay.regionAt(9, "the quack"))
        assertNull(replay.externalRegionForCommit({ 9 }) { null })
    }

    @Test
    fun missingOrClearedRegionsAreNotAdopted() {
        val replay = controller()
        assertNull(replay.regionAt(9, "the quick"))

        replay.markWord("quick", endCursor = 9)
        replay.clearExternalRegion()
        assertNull(replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionReportedDuringAnActiveCompositionIsNotRecorded() {
        val replay = controller()
        replay.updateComposingRegion(
            regionText = "quick",
            composingText = "qui",
            isComposingTextActive = true,
            regionEndCursor = 9,
        )

        assertNull(replay.regionAt(9, "the quick"))
    }
}
