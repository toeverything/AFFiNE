package app.affine.pro.plugin

import android.app.Activity
import android.content.Intent
import android.util.Base64
import androidx.activity.result.ActivityResult
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.ActivityCallback
import com.getcapacitor.annotation.CapacitorPlugin
import kotlinx.coroutines.Dispatchers
import timber.log.Timber
import java.io.File
import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Saves files the web layer hands over. The WebView ignores `<a download>`,
 * so the file is staged in the cache directory and then written wherever the
 * user picks in the system "Save as" dialog. No storage permission is needed.
 */
@CapacitorPlugin(name = "FileSaver")
class FileSaverPlugin : Plugin() {

    private val staging by lazy { FileSaverStaging(File(context.cacheDir, "file-saver")) }

    // Capacitor keeps one pending call per activity result, so a second
    // picker would take over the first save's call.
    private val saveInProgress = AtomicBoolean(false)

    @PluginMethod
    fun begin(call: PluginCall) {
        launch(Dispatchers.IO) {
            try {
                val id = staging.begin(
                    name = call.getString("name").orEmpty(),
                    mimeType = call.getString("mimeType").orEmpty(),
                )
                call.resolve(JSObject().apply { put("id", id) })
            } catch (e: Exception) {
                Timber.e(e, "Failed to prepare the file.")
                call.reject("Failed to prepare the file.", null, e)
            }
        }
    }

    @PluginMethod
    fun append(call: PluginCall) {
        launch(Dispatchers.IO) {
            try {
                val bytes = Base64.decode(call.getStringEnsure("data"), Base64.DEFAULT)
                staging.append(call.getStringEnsure("id"), bytes)
                call.resolve()
            } catch (e: Exception) {
                Timber.e(e, "Failed to write the file.")
                call.reject("Failed to write the file.", null, e)
            }
        }
    }

    @PluginMethod
    fun save(call: PluginCall) {
        val staged = call.getString("id")?.let(staging::get)
        if (staged == null) {
            call.reject("Unknown file.")
            return
        }

        if (!saveInProgress.compareAndSet(false, true)) {
            staging.discard(staged.id)
            call.reject("Another file is being saved.")
            return
        }

        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = staged.mimeType
            putExtra(Intent.EXTRA_TITLE, staged.name)
        }
        try {
            startActivityForResult(call, intent, "onSaveLocationPicked")
        } catch (e: Exception) {
            // No app handles ACTION_CREATE_DOCUMENT on this device.
            saveInProgress.set(false)
            Timber.e(e, "Failed to open the save dialog.")
            staging.discard(staged.id)
            call.reject("Failed to open the save dialog.", null, e)
        }
    }

    @PluginMethod
    fun discard(call: PluginCall) {
        call.getString("id")?.let(staging::discard)
        call.resolve()
    }

    @ActivityCallback
    private fun onSaveLocationPicked(call: PluginCall?, result: ActivityResult) {
        saveInProgress.set(false)
        if (call == null) return
        // The entry stays staged until the copy is done, so a concurrent
        // `begin` does not clear the file that is being copied.
        val staged = call.getString("id")?.let(staging::get)
        if (staged == null) {
            call.reject("Unknown file.")
            return
        }

        val uri = result.data?.data
        if (result.resultCode != Activity.RESULT_OK || uri == null) {
            staging.discard(staged.id)
            call.resolve(JSObject().apply { put("saved", false) })
            return
        }

        launch(Dispatchers.IO) {
            try {
                val output = context.contentResolver.openOutputStream(uri, "w")
                    ?: throw IOException("Failed to open $uri")
                output.use { out -> staged.file.inputStream().use { it.copyTo(out) } }
                call.resolve(JSObject().apply { put("saved", true) })
            } catch (e: Exception) {
                Timber.e(e, "Failed to save the file.")
                call.reject("Failed to save the file.", null, e)
            } finally {
                staging.discard(staged.id)
            }
        }
    }
}
