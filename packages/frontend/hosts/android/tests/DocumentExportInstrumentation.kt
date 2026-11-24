package app.affine.pro.host

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.graphics.pdf.PdfRenderer
import android.net.Uri
import android.os.Build
import android.os.Bundle
import java.io.File
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

/** Native device check for the generated PDF and the private sharing provider. */
class DocumentExportInstrumentation : Instrumentation() {
  override fun onCreate(arguments: Bundle?) {
    super.onCreate(arguments)
    start()
  }

  override fun onStart() {
    val result = Bundle()
    try {
      checkDocumentExport()
      result.putString("stream", "PASS: export PDF, file URI, and read grant\n")
      finish(Activity.RESULT_OK, result)
    } catch (error: Exception) {
      result.putString("stream", error.stackTraceToString())
      finish(Activity.RESULT_CANCELED, result)
    }
  }

  private fun checkDocumentExport() {
    val provider = requireNotNull(targetContext.packageManager.resolveContentProvider(
      ExportFiles.authority(targetContext), 0,
    ))
    check(!provider.exported && provider.grantUriPermissions)
    val dir = File(ExportFiles.root(targetContext), UUID.randomUUID().toString())
    check(dir.mkdirs())
    try {
      val file = File(dir, "Document.pdf")
      val paragraphs = JSONArray()
      for (index in 1..180) {
        paragraphs.put(JSONObject().put("kind", "body").put("text", "Selectable line ${index}."))
      }
      ExportPdf.write(JSONObject().put("paragraphs", paragraphs).toString(), file)
      val uri = ExportFiles.uri(targetContext, file)
      val resolver = targetContext.contentResolver
      check(resolver.getType(uri) == "application/pdf")
      val descriptor = requireNotNull(resolver.openFileDescriptor(uri, "r"))
      PdfRenderer(descriptor).use { pdf ->
        check(pdf.pageCount > 1)
        pdf.openPage(0).use { page ->
          check(page.width == 595 && page.height == 842)
          if (Build.VERSION.SDK_INT >= 35) check(page.textContents.any { it.text.contains("Selectable line 1.") })
        }
        if (Build.VERSION.SDK_INT >= 35) pdf.openPage(pdf.pageCount - 1).use { page ->
          check(page.textContents.any { it.text.contains("Selectable line 180.") })
        }
      }
      check(runCatching { resolver.openFileDescriptor(uri, "rw") }.isFailure)
      val traversal = Uri.Builder().scheme("content").authority(ExportFiles.authority(targetContext))
        .appendPath(dir.name).appendPath("../${file.name}").build()
      check(runCatching { resolver.openFileDescriptor(traversal, "r") }.isFailure)
      val send = NativeDocumentExport.shareIntent(uri, "application/pdf", file.name)
      check(send.action == Intent.ACTION_SEND)
      check(send.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
      check(send.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION == 0)
      check(send.clipData?.getItemAt(0)?.uri == uri)
    } finally {
      dir.deleteRecursively()
    }
  }
}
