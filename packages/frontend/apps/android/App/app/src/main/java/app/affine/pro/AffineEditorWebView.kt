package app.affine.pro

import android.content.Context
import android.util.AttributeSet
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import com.getcapacitor.CapacitorWebView

class AffineEditorWebView(
    context: Context,
    attrs: AttributeSet,
) : CapacitorWebView(context, attrs) {
    @Volatile
    private var inputConnection: AffineInputConnection? = null
    @Volatile
    private var editorFocused = false
    private var imeBridgeInstalled = false
    @Volatile
    private var isTrustedPage = false

    private val imeBridge = AffineImeBridge(
        isTrustedPage = { this.isTrustedPage },
        requestRestartInput = ::requestRestartInput,
        inputConnection = { inputConnection },
        onEditorFocusedChanged = { focused -> editorFocused = focused },
    )

    fun updateAndroidIMEBridge(url: String?, expectedOrigin: String?) {
        val shouldInstallBridge = isTrustedAffineOrigin(url, expectedOrigin)
        if (shouldInstallBridge == imeBridgeInstalled) {
            isTrustedPage = shouldInstallBridge
            return
        }

        if (shouldInstallBridge) {
            addJavascriptInterface(imeBridge, AFFINE_IME_BRIDGE_NAME)
            imeBridgeInstalled = true
            isTrustedPage = true
        } else {
            isTrustedPage = false
            imeBridgeInstalled = false
            removeJavascriptInterface(AFFINE_IME_BRIDGE_NAME)
            editorFocused = false
        }
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        removeCallbacks(restartInput)
        inputConnection = super.onCreateInputConnection(outAttrs)?.let { connection ->
            AffineInputConnection(connection, { editorFocused }) { direction ->
                dispatchAndroidEditorInput(this, direction)
            }
        }
        return inputConnection
    }

    private val restartInput = Runnable {
        if (isTrustedPage && inputConnection?.composing == false) {
            val manager = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            manager?.restartInput(this)
        }
    }

    private fun requestRestartInput(delayMs: Long) {
        removeCallbacks(restartInput)
        postDelayed(restartInput, delayMs)
    }
}
