package app.affine.pro

internal enum class AndroidImeInputType(
    val value: String,
    val key: String,
    val keyCode: Int,
) {
    BACKWARD_DELETE("deleteContentBackward", "Backspace", 8),
    FORWARD_DELETE("deleteContentForward", "Delete", 46),
}

internal fun surroundingDeleteAtBoundary(
    beforeLength: Int,
    afterLength: Int,
    editorFocused: Boolean,
    composing: Boolean,
    textBeforeCursor: () -> CharSequence?,
    textAfterCursor: () -> CharSequence?,
    hasSelection: () -> Boolean,
): AndroidImeInputType? {
    if (!editorFocused || composing) return null

    val direction = when {
        beforeLength > 0 && afterLength == 0 && textBeforeCursor()?.isEmpty() == true ->
            AndroidImeInputType.BACKWARD_DELETE
        afterLength > 0 && beforeLength == 0 && textAfterCursor()?.isEmpty() == true ->
            AndroidImeInputType.FORWARD_DELETE
        else -> null
    }
    // A surrounding delete must leave any selected text intact.
    return direction?.takeUnless { hasSelection() }
}
