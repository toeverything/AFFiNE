package app.affine.pro

import org.junit.Assert.assertEquals
import org.junit.Test

class CjkComposingTextTest {
    @Test
    fun onlyCjkKeyboardsComposeCjkText() {
        val cases = listOf(
            "hiragana" to ("に" to true),
            "katakana" to ("ニホン" to true),
            "halfwidth katakana" to ("ﾆﾎﾝ" to true),
            "kanji" to ("日本" to true),
            "hangul syllables" to ("한국" to true),
            "hangul jamo" to ("ㅎ" to true),
            "bopomofo" to ("ㄋㄧ" to true),
            "hanzi outside the BMP" to ("𠀋" to true),
            "fullwidth romaji" to ("ｎ" to true),
            "kana after romaji" to ("にｈ" to true),
            "latin" to ("hello" to false),
            "latin with accents" to ("café" to false),
            "cyrillic" to ("привет" to false),
            "ascii punctuation" to ("Hello, world." to false),
            "emoji" to ("👍" to false),
            "cjk punctuation alone" to ("、" to false),
            "empty" to ("" to false),
        )

        for ((name, case) in cases) {
            val (text, expected) = case
            assertEquals(name, expected, isCjkComposingText(text))
        }
        assertEquals("null", false, isCjkComposingText(null))
    }
}
