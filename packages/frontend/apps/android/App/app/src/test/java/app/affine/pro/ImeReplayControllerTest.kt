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

    // The region the controller hands out, as text with the cursor shown as "|".
    private fun ImeReplayController.regionAt(cursor: Int, editorText: String): String? {
        val region = externalRegionAtCursor(
            cursor = { cursor },
            textBeforeCursor = { length -> editorText.substring(0, cursor).takeLast(length) },
            textAfterCursor = { length -> editorText.substring(cursor).take(length) },
        ) ?: return null
        val split = region.cursor - region.start
        return region.text.substring(0, split) + "|" + region.text.substring(split)
    }

    // HeliBoard after every keystroke: finishComposingText(), then setComposingRegion over the
    // word typed so far. On space it sends commitText(word), on autocorrect commitText(fix),
    // and on backspacing the last letter commitText(""), each meant to replace that region.
    private fun ImeReplayController.markWord(word: String, endCursor: Int) {
        markWord(word, start = endCursor - word.length, cursor = endCursor)
    }

    private fun ImeReplayController.markWord(word: String, start: Int, cursor: Int) {
        assertNull(
            updateComposingRegion(
                regionText = word,
                composingText = "",
                isComposingTextActive = false,
                regionStart = start,
                cursor = cursor,
            ),
        )
    }

    @Test
    fun regionEndingAtTheCursorIsAdoptedForTheNextCommit() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        assertEquals("quick|", replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionStaysValidWhileTheUserPauses() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)
        clock += 10_000L

        assertEquals("quick|", replay.regionAt(9, "the quick"))
    }

    // HeliBoard marks the whole word around the cursor and commits a suggestion over it.
    @Test
    fun regionAroundTheCursorIsAdopted() {
        val replay = controller()
        replay.markWord("quick", start = 4, cursor = 7)

        assertEquals("qui|ck", replay.regionAt(7, "the quick fox"))
        // The wrapper moves the cursor to the region's end before replacing it.
        assertEquals(9, replay.externalRegionAtCursor({ 7 }, { "qui" }, { "ck" })?.end)
    }

    @Test
    fun regionStartingAtTheCursorIsAdopted() {
        val replay = controller()
        replay.markWord("quick", start = 4, cursor = 4)

        assertEquals("|quick", replay.regionAt(4, "the quick fox"))
    }

    @Test
    fun regionThatDidNotContainTheCursorIsNotAdopted() {
        val replay = controller()
        // AnySoftKeyboard marks the next word when its cursor tracking lags.
        replay.markWord("dog", start = 4, cursor = 3)
        assertNull(replay.regionAt(3, "big dog"))

        replay.markWord("big", start = 0, cursor = 4)
        assertNull(replay.regionAt(4, "big dog"))

        replay.markWord("quick", start = 4, cursor = ImeReplayController.NO_CURSOR)
        assertNull(replay.regionAt(9, "the quick"))
    }

    @Test
    fun regionIsNotAdoptedOnceTheCursorMoved() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        // The same word elsewhere in the text must not be replaced.
        assertNull(replay.regionAt(19, "the quick and quick"))
        assertNull(replay.regionAt(ImeReplayController.NO_CURSOR, "the quick"))

        // Moving the cursor within the region invalidates it too.
        replay.markWord("quick", start = 4, cursor = 7)
        assertNull(replay.regionAt(6, "the quick fox"))
    }

    @Test
    fun regionIsNotAdoptedOnceTheTextBeforeTheCursorChanged() {
        val replay = controller()
        replay.markWord("quick", endCursor = 9)

        assertNull(replay.regionAt(9, "the quack"))
        assertNull(replay.externalRegionAtCursor({ 9 }, { null }, { null }))
    }

    @Test
    fun regionIsNotAdoptedOnceTheTextAfterTheCursorChanged() {
        val replay = controller()
        replay.markWord("quick", start = 4, cursor = 7)

        assertNull(replay.regionAt(7, "the quiet fox"))
        assertNull(replay.regionAt(7, "the qui"))
        assertNull(replay.externalRegionAtCursor({ 7 }, { "qui" }, { null }))
    }

    @Test
    fun missingOrClearedRegionsAreNotAdopted() {
        val replay = controller()
        assertNull(replay.regionAt(9, "the quick"))

        replay.markWord("quick", endCursor = 9)
        replay.clearExternalRegion()
        assertNull(replay.regionAt(9, "the quick"))
    }

    // setComposingText only adopts a region at the cursor once the replay heuristics no longer
    // apply to it, so Gboard's delete replays inside the window keep their existing handling.
    @Test
    fun regionLeavesTheReplayWindowAfter500ms() {
        val replay = controller()
        assertEquals(false, replay.isExternalRegionPastReplayWindow())

        replay.markWord("Boundary", endCursor = 8)
        clock += 500L
        assertEquals(false, replay.isExternalRegionPastReplayWindow())
        clock += 1L
        assertEquals(true, replay.isExternalRegionPastReplayWindow())

        replay.clearExternalRegion()
        assertEquals(false, replay.isExternalRegionPastReplayWindow())
    }

    @Test
    fun regionReportedDuringAnActiveCompositionIsNotRecorded() {
        val replay = controller()
        replay.updateComposingRegion(
            regionText = "quick",
            composingText = "qui",
            isComposingTextActive = true,
            regionStart = 4,
            cursor = 9,
        )

        assertNull(replay.regionAt(9, "the quick"))
    }
}
