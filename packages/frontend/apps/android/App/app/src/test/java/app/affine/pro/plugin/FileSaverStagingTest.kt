package app.affine.pro.plugin

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class FileSaverStagingTest {

    @get:Rule
    val temporaryFolder = TemporaryFolder()

    private fun staging() = FileSaverStaging(File(temporaryFolder.root, "file-saver"))

    @Test
    fun appendsChunksInOrder() {
        val staging = staging()
        val id = staging.begin("report.pdf", "application/pdf")

        staging.append(id, byteArrayOf(1, 2))
        staging.append(id, byteArrayOf(3))

        val staged = staging.get(id)!!
        assertEquals("report.pdf", staged.name)
        assertEquals("application/pdf", staged.mimeType)
        assertArrayEquals(byteArrayOf(1, 2, 3), staged.file.readBytes())

        staging.discard(id)
        assertNull(staging.get(id))
    }

    @Test
    fun fillsInMissingNameAndMimeType() {
        val staging = staging()
        val staged = staging.get(staging.begin("  ", ""))!!

        assertEquals("file", staged.name)
        assertEquals("application/octet-stream", staged.mimeType)
    }

    @Test
    fun discardDeletesTheFile() {
        val staging = staging()
        val id = staging.begin("a.txt", "text/plain")
        val file = staging.get(id)!!.file

        staging.discard(id)

        assertFalse(file.exists())
        assertThrows(IllegalArgumentException::class.java) {
            staging.append(id, byteArrayOf(1))
        }
    }

    @Test
    fun clearsAbandonedFilesWhenNothingIsInFlight() {
        val root = File(temporaryFolder.root, "file-saver")
        val leftover = File(root, "leftover").apply {
            parentFile!!.mkdirs()
            writeText("stale")
        }
        val staging = FileSaverStaging(root)

        val first = staging.begin("a.txt", "text/plain")
        assertFalse(leftover.exists())

        staging.begin("b.txt", "text/plain")
        assertTrue(staging.get(first)!!.file.exists())
    }
}
