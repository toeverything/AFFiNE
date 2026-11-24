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
import java.util.concurrent.CompletableFuture
import java.util.concurrent.FutureTask
import org.json.JSONArray
import org.json.JSONObject

/** Native device check for original downloads, generated PDFs, and the private sharing provider. */
class DocumentExportInstrumentation : Instrumentation() {
  override fun onCreate(arguments: Bundle?) {
    super.onCreate(arguments)
    start()
  }

  override fun onStart() {
    val result = Bundle()
    try {
      val originals = FutureTask<Unit> { checkOriginalDownload() }
      runOnMainSync(originals)
      originals.get()
      checkWriteResults()
      result.putString("downloads", "PASS: stale picker, late result, cancel, open, write and close")
      checkDocumentExport()
      result.putString("stream", "PASS: original downloads, export PDF, file URI, and read grant\n")
      finish(Activity.RESULT_OK, result)
    } catch (error: Exception) {
      result.putString("stream", error.stackTraceToString())
      finish(Activity.RESULT_CANCELED, result)
    }
  }

  private fun checkOriginalDownload() {
    val raw = byteArrayOf(0x25, 0x50, 0x44, 0x46, 0, -1)
    for ((name, mime) in listOf("原件.pdf" to "application/pdf", "示例.txt" to "text/plain", "图片.jpg" to "image/jpeg")) {
      val header = java.nio.ByteBuffer.allocate(8).putLong(17).array() +
        byteArrayOf(0, mime.length.toByte()) + mime.toByteArray() +
        byteArrayOf(name.toByteArray().size.toByte()) + name.toByteArray()
      check(runCatching { OriginalDownload(header) }.isFailure)
      val item = OriginalDownload(header + raw)
      check(item.generation == 17L)
      val target = item.intent()
      check(target.action == Intent.ACTION_CREATE_DOCUMENT && target.type == mime)
      check(target.hasCategory(Intent.CATEGORY_OPENABLE))
      check(target.getStringExtra(Intent.EXTRA_TITLE) == name)
      val output = java.io.ByteArrayOutputStream()
      item.writeTo(output)
      check(output.toByteArray().contentEquals(raw))
      check(runCatching { item.writeTo(null) }.isFailure)
      val failed = object : java.io.ByteArrayOutputStream() {
        override fun close() = throw java.io.IOException("Cannot close the file.")
      }
      check(runCatching { item.writeTo(failed) }.isFailure)
      checkPickerResults(header + raw)
    }
    check(ExportFiles.mime("示例.txt") == null && ExportFiles.mime("图片.jpg") == null)
  }

  private fun checkPickerResults(wire: ByteArray) {
    val launches = mutableListOf<Int>()
    val replies = mutableListOf<ExportOutcome>()
    var current = 17L
    val activity = object : Activity() {
      override fun hasWindowFocus() = true
      @Deprecated("The host uses the framework Activity result callback.")
      override fun startActivityForResult(intent: Intent, requestCode: Int) {
        check(intent.action == Intent.ACTION_CREATE_DOCUMENT)
        launches.add(requestCode)
      }
    }
    val export = NativeDocumentExport(activity, { it == current }, {
      error("An expired request must not open a destination.")
    }) { id, outcome ->
      check(id == current)
      replies.add(outcome)
    }
    for ((status, data, expected) in listOf(
      Triple(Activity.RESULT_CANCELED, null, ExportOutcome.DISMISSED),
      Triple(Activity.RESULT_OK, Intent(), ExportOutcome.FAILED),
      Triple(Activity.RESULT_OK, Intent().setData(Uri.parse("file:///unavailable")), ExportOutcome.FAILED),
    )) {
      launches.clear()
      replies.clear()
      export.submit(wire)
      export.submit(wire)
      val code = launches.single()
      check(!export.onResult(1411, status, data))
      check(replies.isEmpty())
      check(export.onResult(code, status, data))
      check(!export.onResult(code, status, data))
      check(replies.single() == expected)
    }
    replies.clear()
    export.submit(wire)
    val old = launches.last()
    current = 18L
    val second = wire.copyOf()
    java.nio.ByteBuffer.wrap(second).putLong(current)
    export.submit(second)
    val next = launches.last()
    check(next != old && replies.isEmpty())
    val accepted = Intent().setData(Uri.parse("content://test/old"))
    check(export.onResult(old, Activity.RESULT_OK, accepted))
    check(replies.isEmpty())
    check(export.onResult(next, Activity.RESULT_CANCELED, null))
    check(replies.single() == ExportOutcome.DISMISSED)
    replies.clear()
    export.submit(second)
    current = 19L
    check(export.onResult(launches.last(), Activity.RESULT_OK, accepted))
    check(replies.isEmpty())
  }

  private fun checkWriteResults() {
    val wire = java.nio.ByteBuffer.allocate(8).putLong(27).array() +
      byteArrayOf(0, 10) + "text/plain".toByteArray() + byteArrayOf(5) + "a.txt".toByteArray() + byteArrayOf(42)
    for (failure in listOf("open", "write", "close", "none")) {
      val reply = CompletableFuture<ExportOutcome>()
      val output = object : java.io.ByteArrayOutputStream() {
        var closed = false
        override fun write(b: ByteArray, off: Int, len: Int) {
          if (failure == "write") throw java.io.IOException("Write failed.")
          super.write(b, off, len)
        }
        override fun close() {
          closed = true
          if (failure == "close") throw java.io.IOException("Close failed.")
        }
      }
      val start = FutureTask<Unit> {
        var code = -1
        val activity = object : Activity() {
          override fun hasWindowFocus() = true
          @Deprecated("The host uses the framework Activity result callback.")
          override fun startActivityForResult(intent: Intent, requestCode: Int) {
            code = requestCode
          }
        }
        val export = NativeDocumentExport(activity, { it == 27L }, {
          if (failure == "open") null else output
        }) { id, result -> check(id == 27L && reply.complete(result)) }
        export.submit(wire)
        val data = Intent().setData(Uri.parse("content://test/destination"))
        check(export.onResult(code, Activity.RESULT_OK, data))
        check(!export.onResult(code, Activity.RESULT_OK, data))
      }
      runOnMainSync(start)
      start.get()
      val expected = if (failure == "none") ExportOutcome.COMPLETED else ExportOutcome.FAILED
      check(reply.get() == expected)
      check(output.closed == (failure != "open"))
      if (failure == "none") check(output.toByteArray().contentEquals(byteArrayOf(42)))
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
