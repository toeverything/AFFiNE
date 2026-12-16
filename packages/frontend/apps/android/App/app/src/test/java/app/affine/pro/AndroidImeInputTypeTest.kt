package app.affine.pro

import org.junit.Assert.assertEquals
import org.junit.Test

class AndroidImeInputTypeTest {
    private data class DeleteCase(
        val name: String,
        val beforeLength: Int,
        val afterLength: Int,
        val textBefore: String?,
        val textAfter: String?,
        val expected: AndroidImeInputType? = null,
        val focused: Boolean = true,
        val composing: Boolean = false,
        val selected: Boolean = false,
        val expectedQueries: List<String> = emptyList(),
    )

    @Test
    fun surroundingDeletesDispatchOnlyAtTheFocusedEditorBoundary() {
        val backward = AndroidImeInputType.BACKWARD_DELETE
        val forward = AndroidImeInputType.FORWARD_DELETE
        val before = listOf("before")
        val after = listOf("after")
        val beforeBoundary = before + "selection"
        val afterBoundary = after + "selection"
        val cases = listOf(
            DeleteCase("start", 1, 0, "", "a", backward, expectedQueries = beforeBoundary),
            DeleteCase("end", 0, 1, "a", "", forward, expectedQueries = afterBoundary),
            DeleteCase("empty editor backward", 1, 0, "", "", backward, expectedQueries = beforeBoundary),
            DeleteCase("empty editor forward", 0, 1, "", "", forward, expectedQueries = afterBoundary),
            DeleteCase("selection at start", 1, 0, "", "a", selected = true, expectedQueries = beforeBoundary),
            DeleteCase("backward inside text", 1, 0, "a", "", expectedQueries = before),
            DeleteCase("forward inside text", 0, 1, "", "a", expectedQueries = after),
            DeleteCase("unavailable text before", 1, 0, null, "", expectedQueries = before),
            DeleteCase("unavailable text after", 0, 1, "", null, expectedQueries = after),
            DeleteCase("both directions", 1, 1, "", ""),
            DeleteCase("zero lengths", 0, 0, "", ""),
            DeleteCase("unfocused editor", 1, 0, "", "", focused = false),
            DeleteCase("active composition", 1, 0, "", "", composing = true),
        )

        for (case in cases) {
            val queries = mutableListOf<String>()
            val direction = surroundingDeleteAtBoundary(
                case.beforeLength,
                case.afterLength,
                editorFocused = case.focused,
                composing = case.composing,
                textBeforeCursor = {
                    queries.add("before")
                    case.textBefore
                },
                textAfterCursor = {
                    queries.add("after")
                    case.textAfter
                },
                hasSelection = {
                    queries.add("selection")
                    case.selected
                },
            )
            assertEquals(case.name, case.expected, direction)
            assertEquals(case.name, case.expectedQueries, queries)
        }
    }
}
