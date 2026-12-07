package app.affine.pro.plugin

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.UUID

/** A file staged by [FileSaverPlugin] until the user picks where to save it. */
class StagedFile(val id: String, val file: File, val name: String, val mimeType: String)

/**
 * Keeps staged files in [root]. The web layer sends a file in chunks, so a
 * large attachment never crosses the bridge as a single string.
 */
class FileSaverStaging(private val root: File) {
    private val files = mutableMapOf<String, StagedFile>()

    @Synchronized
    fun begin(name: String, mimeType: String): String {
        // Nothing is in flight, so anything left here was abandoned.
        if (files.isEmpty()) root.deleteRecursively()
        if (!root.isDirectory && !root.mkdirs()) {
            throw IOException("Failed to create ${root.path}")
        }

        val id = UUID.randomUUID().toString()
        val file = File(root, id)
        if (!file.createNewFile()) throw IOException("Failed to create ${file.path}")
        files[id] = StagedFile(
            id = id,
            file = file,
            name = name.trim().ifEmpty { "file" },
            mimeType = mimeType.ifBlank { "application/octet-stream" },
        )
        return id
    }

    @Synchronized
    fun append(id: String, bytes: ByteArray) {
        val staged = files[id] ?: throw IllegalArgumentException("Unknown file.")
        FileOutputStream(staged.file, true).use { it.write(bytes) }
    }

    @Synchronized
    fun get(id: String): StagedFile? = files[id]

    /** Removes the file from staging; the caller deletes it when done. */
    @Synchronized
    fun take(id: String): StagedFile? = files.remove(id)

    @Synchronized
    fun discard(id: String) {
        files.remove(id)?.file?.delete()
    }
}
