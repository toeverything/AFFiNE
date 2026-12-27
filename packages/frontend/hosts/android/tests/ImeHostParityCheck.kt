import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.inputmethod.InputConnection
import app.affine.pro.host.AffineImeController
import app.affine.pro.host.ImeSync
import app.affine.pro.host.imeSyncAction
import app.affine.pro.host.AffineSurfaceView
import app.affine.pro.host.ExportFiles
import app.affine.pro.host.ShareDiskInbox
import app.affine.pro.host.ShellAccessibilityContentThrottle
import app.affine.pro.host.ShellAccessibilityNode
import app.affine.pro.host.ShellAccessibilityText
import app.affine.pro.host.ShellAccessibilityViews
import app.affine.pro.host.ShareIntentBridge
import app.affine.pro.host.ShareReceiverActivity
import app.affine.pro.host.AndroidAutofillController
import app.affine.pro.host.AndroidBackDispatcher
import app.affine.pro.host.AndroidBootstrapCoordinator
import app.affine.pro.host.BootstrapOutcome
import app.affine.pro.host.AndroidPdfPageRenderer
import app.affine.pro.host.AndroidSelectionCoordinator
import app.affine.pro.host.AuthSessionStore
import app.affine.pro.host.AuthTokenCipher
import app.affine.pro.host.CloudHostBridge
import app.affine.pro.host.CustomTabAuthTracker
import app.affine.pro.host.DocumentSelectionHandles
import app.affine.pro.host.AutofillPlatformBackend
import app.affine.pro.host.CaretBounds
import app.affine.pro.host.HostClipboard
import app.affine.pro.host.HostDocumentBufferController
import app.affine.pro.host.HostDocumentStore
import app.affine.pro.host.InMemoryAesKeyProvider
import app.affine.pro.host.LegacyLocalStorageProbe
import app.affine.pro.host.MiniWebSocket
import app.affine.pro.host.NativeBridge
import app.affine.pro.host.OpenResult
import app.affine.pro.host.OrderedSocket
import app.affine.pro.host.PdfPageBackend
import app.affine.pro.host.Rfc4648Base64
import app.affine.pro.host.SecretKeyProvider
import app.affine.pro.host.SelectionGestureController
import app.affine.pro.host.ShellBootstrapState
import app.affine.pro.host.TextLayoutAuthority
import app.affine.pro.host.needsCloudRestore
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.net.URI
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.SSLSocketFactory

private fun checkEq(actual: Any?, expected: Any?, label: String) {
  if (actual != expected) {
    throw AssertionError("$label: expected=<$expected> actual=<$actual>")
  }
}

private fun withHost(block: (InputConnection, AffineImeController) -> Unit) {
  val handle = NativeBridge.nativeCreateHost()
  checkEq(handle != 0L, true, "nativeCreateHost returned non-zero handle")
  try {
    val ic = AffineSurfaceView.createInputConnection({ handle })
    val ime = AffineImeController { handle }
    block(ic, ime)
  } finally {
    NativeBridge.nativeDestroyHost(handle)
  }
}

private fun websocketUpgradeChecks() {
  // Warm up default JSSE/truststore initialization before timing the 1s wss handshake check.
  SSLSocketFactory.getDefault().createSocket().use {}
  for ((scheme, cancel) in listOf("ws" to false, "wss" to false, "ws" to true)) {
    ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
      val connected = CountDownLatch(1)
      val finished = CountDownLatch(1)
      val serverTask = FutureTask {
        server.accept().use { socket ->
          if (scheme == "ws") {
            val input = BufferedInputStream(socket.getInputStream())
            while (MiniWebSocket.readLine(input).isNotEmpty()) Unit
          }
          connected.countDown()
          while (socket.getInputStream().read() != -1) Unit
        }
      }
      Thread(serverTask, "parity-ws-stall").apply { isDaemon = true; start() }
      val events = mutableListOf<String>()
      val client = MiniWebSocket(
        URI("$scheme://127.0.0.1:${server.localPort}"), emptyList(),
        object : MiniWebSocket.Listener {
          override fun onOpen() { events.add("open") }
          override fun onText(text: String) { events.add("text") }
          override fun onBinary(bytes: ByteArray) { events.add("binary") }
          override fun onClosed(reason: String) { events.add(reason) }
        },
        handshakeTimeoutMs = if (cancel) 30_000 else 1_000,
      )
      val reader = Thread {
        try {
          client.run()
          client.run()
        } finally {
          finished.countDown()
        }
      }.apply { isDaemon = true; start() }
      try {
        check(connected.await(10, TimeUnit.SECONDS)) { "WebSocket reached $scheme server" }
        if (cancel) client.close()
        check(finished.await(10, TimeUnit.SECONDS)) { "WebSocket reader stopped" }
        serverTask.get(10, TimeUnit.SECONDS)
        val expected = if (cancel) "WebSocket closed" else "WebSocket handshake timed out"
        checkEq(events, listOf(expected), "$scheme handshake reports one terminal event")
      } finally {
        client.close()
        reader.join(10_000)
      }
    }
  }
}

private fun maskedWebSocketFrameChecks() {
  val mask = byteArrayOf(0x12, 0xA0.toByte(), 0x34, 0x8D.toByte())
  fun before(payload: ByteArray): ByteArray {
    val frame = ByteArrayOutputStream(payload.size + 14)
    frame.write(0x82)
    when {
      payload.size < 126 -> frame.write(0x80 or payload.size)
      payload.size <= 0xFFFF -> {
        frame.write(0x80 or 126)
        frame.write(payload.size ushr 8)
        frame.write(payload.size and 0xFF)
      }
      else -> {
        frame.write(0x80 or 127)
        for (shift in 56 downTo 0 step 8) {
          frame.write(((payload.size.toLong() ushr shift) and 0xFF).toInt())
        }
      }
    }
    frame.write(mask)
    for (i in payload.indices) frame.write(payload[i].toInt() xor mask[i % 4].toInt())
    return frame.toByteArray()
  }

  fun after(payload: ByteArray) = MiniWebSocket.maskedFrame(MiniWebSocket.OP_BINARY, payload, mask)
  fun measure(payload: ByteArray, count: Int, encode: (ByteArray) -> ByteArray): Pair<Long, Int> {
    var check = 0
    val start = System.nanoTime()
    repeat(count) { check += encode(payload).last().toInt() }
    return TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start) to check
  }

  val large = 4 * 1024 * 1024
  for (size in listOf(0, 1, 125, 126, 65_536, large)) {
    val payload = ByteArray(size) { it.toByte() }
    val frame = after(payload)
    check(before(payload).contentEquals(frame)) { "Masked frame bytes match for $size B" }
    val input = DataInputStream(frame.inputStream())
    checkEq(input.readUnsignedByte(), 0x82, "WebSocket binary opcode and FIN")
    val lengthByte = input.readUnsignedByte()
    checkEq(lengthByte and 0x80, 0x80, "Client mask bit")
    val length = when (val marker = lengthByte and 0x7F) {
      126 -> input.readUnsignedShort().toLong()
      127 -> input.readLong()
      else -> marker.toLong()
    }
    checkEq(length, size.toLong(), "WebSocket length")
    val key = ByteArray(4).also(input::readFully)
    val decoded = ByteArray(size).also(input::readFully)
    for (i in decoded.indices) decoded[i] = (decoded[i].toInt() xor key[i and 3].toInt()).toByte()
    check(decoded.contentEquals(payload)) { "Decoded payload matches for $size B" }
    checkEq(input.read(), -1, "WebSocket frame ends after payload")

    val count = (12 * large / size.coerceAtLeast(1)).coerceAtMost(100_000)
    repeat(2) { before(payload); after(payload) }
    repeat(3) {
      val (oldMs, oldCheck) = measure(payload, count, ::before)
      val (newMs, newCheck) = measure(payload, count, ::after)
      checkEq(newCheck, oldCheck, "WebSocket benchmark output")
      println("$count x $size B WebSocket frames (ms) old=$oldMs new=$newMs")
    }
  }
}

private fun boundedCloudHttpChecks() {
  val limit = CloudHostBridge.MAX_HTTP_BODY_BYTES
  for ((size, chunked) in listOf(0 to false, limit to true, (limit + 1) to true, (limit + 1) to false)) {
    ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
      val request = FutureTask {
        server.accept().use { socket ->
          val input = BufferedInputStream(socket.getInputStream())
          while (MiniWebSocket.readLine(input).isNotEmpty()) Unit
          val framing = if (chunked) "Transfer-Encoding: chunked" else "Content-Length: $size"
          val out = socket.getOutputStream()
          out.write("HTTP/1.1 200 OK\r\n$framing\r\nConnection: close\r\n\r\n".toByteArray())
          val block = ByteArray(64 * 1024) { 0x53 }
          var remaining = size
          while (remaining > 0) {
            val count = minOf(block.size, remaining)
            if (chunked) out.write("${count.toString(16)}\r\n".toByteArray())
            out.write(block, 0, count)
            if (chunked) out.write("\r\n".toByteArray())
            remaining -= count
          }
          if (chunked && size <= limit) out.write("0\r\n\r\n".toByteArray())
        }
      }
      Thread(request, "parity-http-body").apply { isDaemon = true; start() }
      val (status, _, body) = CloudHostBridge.http("GET", "http://127.0.0.1:${server.localPort}", emptyList(), null)
      val tooLarge = size > limit
      checkEq(status, if (tooLarge) CloudHostBridge.HTTP_BODY_TOO_LARGE else 200L, "HTTP body status")
      checkEq(body.size, if (tooLarge) 0 else size, "HTTP body size")
      if (body.isNotEmpty()) checkEq(body.last(), 0x53.toByte(), "HTTP body tail")
      request.get(10, TimeUnit.SECONDS)
    }
  }
  checkEq(
    CloudHostBridge.http("GET", "file:/unused", emptyList(), null).first,
    CloudHostBridge.HTTP_TRANSPORT_FAILURE,
    "Recoverable HTTP setup exception",
  )
}

private fun cloudEventDispatchChecks() {
  val largePeerJson = """{"type":"peerEvent","payload":"${"a".repeat(4 * 1024 * 1024)}"}"""
  for ((type, json, field) in listOf(
    Triple("account", """{"access":"vault_locked"}""", "access"),
    Triple("accessChanged", """{"access":"vault_locked"}""", "access"),
    Triple("error", """{"command":"restore"}""", "command"),
    Triple("error", """{"command":"authorize"}""", "command"),
    Triple("account", """{"access":"active"}""", "access"),
    Triple("authorize", """{"url":"https://example.com"}""", null),
    Triple("peerEvent", largePeerJson, null),
  )) {
    val fields = mutableListOf<String>()
    val needsRestore = needsCloudRestore(type, json) { data, key ->
      fields.add(key)
      NativeBridge.nativeExtractJsonStringField(data, key)
    }
    checkEq(fields, listOfNotNull(field), "$type JSON fields")
    checkEq(needsRestore, json.contains("vault_locked") || json.contains("restore"), "$type restore decision")
  }
}

private fun checkExportTTLAndPathWhitelist() {
  val root = java.nio.file.Files.createTempDirectory("affine-export").toFile()
  val now = 1_800_000_000_000L
  val oldId = "10000000-0000-4000-a000-000000000000"
  val freshId = "20000000-0000-4000-a000-000000000000"
  try {
    for ((id, age) in listOf(oldId to ExportFiles.TTL_MS + 2000, freshId to ExportFiles.TTL_MS - 2000)) {
      val directory = java.io.File(root, id)
      check(directory.mkdir())
      directory.resolve("笔记.md").writeText("notes")
      check(directory.setLastModified(now - age))
    }
    ExportFiles.clean(root, now)
    checkEq(ExportFiles.resolve(root, oldId, "笔记.md"), null, "old export removed")
    checkEq(ExportFiles.resolve(root, freshId, "笔记.md")?.readText(), "notes", "fresh export retained")
    for (name in listOf("../笔记.md", "path/笔记.md", "a\\b.md", ".hidden.md", "a\u0000.md", "name.exe")) {
      checkEq(ExportFiles.mime(name), null, "unsafe export name")
      checkEq(ExportFiles.resolve(root, freshId, name), null, "unsafe provider name")
    }
    checkEq(ExportFiles.resolve(root, "..", "笔记.md"), null, "unsafe export directory")
    val symlinkRoot = root.resolve(freshId).resolve("link.md")
    java.nio.file.Files.createSymbolicLink(symlinkRoot.toPath(), root.resolve(freshId).resolve("笔记.md").toPath())
    checkEq(ExportFiles.resolve(root, freshId, "link.md"), null, "provider rejects symlinks")
  } finally {
    root.deleteRecursively()
  }
}

private fun documentSelectionHandleGeometryChecks() {
  val handles = DocumentSelectionHandles()
  for (density in listOf(0.75f, 1f, 2.625f)) {
    for (rtl in listOf(false, true)) {
      val geometry = FloatArray(24).apply {
        this[3] = 1f
        this[4] = 40f
        this[5] = 23f
        this[6] = 8f
        this[7] = if (rtl) 1f else 0f
        this[8] = 1f
        this[9] = 110f
        this[10] = 28f
        this[11] = 8f
        this[12] = this[7]
        this[20] = 20f
        this[21] = 52f
      }
      handles.update(geometry, density, 150f * density, 80f * density)
      checkEq(handles.start.tipY, 31f * density, "start tip uses the true caret height")
      checkEq(handles.start.lineCenterY, 27f * density, "drag starts in the selected line")
      checkEq(handles.start.centerX, (if (rtl) 46f else 34f) * density, "start knob direction")
      checkEq(handles.end.centerX, (if (rtl) 104f else 116f) * density, "end knob direction")
      checkEq(handles.hit(handles.start.centerX, 37f * density), 1, "start knob grabs start")
      checkEq(handles.hit(handles.end.centerX, 42f * density), 2, "end knob grabs end")
      checkEq(handles.hit(handles.start.centerX, 26f * density), 0, "text above the stem passes through")
      checkEq(handles.hit(handles.end.centerX, 52f * density), 0, "keyboard region passes through")
      geometry[10] = 48f
      handles.update(geometry, density, 150f * density, 80f * density)
      checkEq(handles.end.visible, false, "an endpoint under the keyboard is hidden")
      checkEq(handles.hit(handles.end.centerX, 51f * density), 0, "hidden handles take no touch")
      handles.clear()
      checkEq(handles.hit(handles.start.centerX, 37f * density), 0, "clearing drops the last hit target")
    }
  }
}

private fun documentSelectionDragCrossoverAndCancelChecks() {
  val host = NativeBridge.nativeCreateHost()
  check(host != 0L)
  try {
    val ic = AffineSurfaceView.createInputConnection({ host })
    check(ic.commitText("abcdefgh", 1))
    val geometry = FloatArray(24)
    val handles = DocumentSelectionHandles()
    fun updateHandles() {
      check(NativeBridge.nativeFillDocumentSelectionGeometry(host, geometry))
      checkEq(geometry[0], 1f, "the editor has a text selection")
      handles.update(geometry, 1f, 412f, 915f)
    }
    check(ic.setSelection(1, 2))
    updateHandles()
    val targetX = handles.start.x
    check(ic.setSelection(2, 5))
    updateHandles()
    val fixedX = handles.start.x
    check(fixedX > targetX)
    val pointer = 17
    val endX = handles.end.x
    val fingerX = handles.end.centerX
    val fingerY = handles.end.tipY + handles.radius
    checkEq(handles.hit(fingerX, fingerY), 2, "the end grip begins the drag")
    check(NativeBridge.nativeDocSelectionBeginDrag(host, 2))
    handles.beginDrag(pointer, handles.end, fingerX, fingerY)
    fun moveTo(x: Float): Boolean =
      handles.moveDrag(pointer, fingerX + x - endX, fingerY, 412f) { caretX, caretY ->
        check(NativeBridge.nativeDocSelectionUpdateDrag(host, caretX, caretY))
      }
    check(moveTo(fixedX))
    updateHandles()
    checkEq(geometry[1], 1f, "moving onto the fixed anchor collapses the selection")
    checkEq(handles.hit(fingerX, fingerY), 0, "collapsed grips hide")
    checkEq(handles.pointerId, pointer, "the collapsed frame keeps the pointer")
    check(moveTo(targetX))
    updateHandles()
    checkEq(geometry[1], 0f, "crossing the anchor expands the selection again")
    checkEq(geometry[2], 1f, "the editor reverses the range")
    val menuSequence = NativeBridge.nativeGetSelectionMenuRequestSeq(host)
    check(handles.finishDrag())
    NativeBridge.nativeDocSelectionEndDrag(host)
    check(NativeBridge.nativeGetSelectionMenuRequestSeq(host) > menuSequence)

    check(NativeBridge.nativeDocSelectionBeginDrag(host, 1))
    handles.beginDrag(pointer, handles.start, handles.start.centerX, handles.start.tipY)
    check(handles.finishDrag())
    NativeBridge.nativeDocSelectionCancelDrag(host)
    checkEq(moveTo(fixedX), false, "a move after cancel does not reach the editor")
    checkEq(NativeBridge.nativeDocSelectionUpdateDrag(host, fixedX, fingerY), false,
      "cancel drops the native anchor")
  } finally {
    NativeBridge.nativeDestroyHost(host)
  }
}

private fun imeSyncActionChecks() {
  // (seq, target, keyboard, code mode, wants keyboard) -> action
  for ((inputs, expected) in listOf(
    listOf(false, false, false, false, true) to null,
    // Typing or composing in the same input: the selection updates, the connection stays.
    listOf(true, false, false, false, true) to ImeSync.UPDATE_SELECTION,
    // A shell field closes and the page editor takes the input back: restart once.
    listOf(true, true, false, false, true) to ImeSync.RESTART,
    listOf(false, true, false, false, true) to ImeSync.RESTART,
    listOf(true, false, true, false, false) to ImeSync.RESTART,
    listOf(true, false, false, true, true) to ImeSync.RESTART,
    listOf(true, false, false, false, false) to ImeSync.NONE,
  )) {
    val (seq, target, keyboard, code, wants) = inputs
    checkEq(imeSyncAction(seq, target, keyboard, code, wants), expected, "imeSyncAction $inputs")
  }
}

private fun shellAccessibilityTextChecks() {
  val json = """
    {
      "nodes": {
        "heading": {
          "role": "heading", "bounds": {"width": 10, "height": 5, "y": 30, "x": 0},
          "name": "Reply", "id": "heading", "value": "Reply",
          "state": {"busy": true, "checked": null, "expanded": null}
        },
        "field": {
          "value": "草稿, {\"state\":false}\n第二行\\\/\t\r\b\f\u0041\uD83D\uDE00",
          "bounds": {"height": 4, "width": 3e0, "x": -0.5, "y": 1},
          "state": {"busy": true, "expanded": true}, "role": "textField",
          "metadata": {"value": "ignore", "state": {"disabled": true}},
          "id": "field", "name": "Prompt", "children": []
        },
        "button": {
          "id": "button", "role": "button", "name": "Appearance", "value": "Light",
          "state": {"checked": false, "busy": false, "expanded": false, "selected": true},
          "bounds": {"x": 1, "y": 20, "width": 3, "height": 4}
        },
        "empty": {
          "id": "empty", "role": "textField", "name": "Search", "value": "",
          "bounds": {"x": 2, "y": 20, "width": 3, "height": 4}
        },
        "cleared": {
          "id": "cleared", "role": "textField", "name": "Search", "value": null,
          "bounds": {"x": 3, "y": 20, "width": 3, "height": 4}
        },
        "legacy": {
          "id": "legacy", "role": "button", "name": "Back",
          "bounds": {"x": 4, "y": 20, "width": 3, "height": 4},
          "state": {"checked": true, "disabled": true}
        },
        "hidden": {
          "id": "hidden", "role": "button", "name": "Hidden",
          "bounds": {"x": 0, "y": 0, "width": 0, "height": 0}
        }
      },
      "rootId": "heading"
    }
  """.trimIndent()
  val draft = "草稿, {\"state\":false}\n第二行\\/\t\r\b\u000cA😀"
  val expectedNodes = listOf(
    ShellAccessibilityNode("field", "textField", "Prompt", -0.5f, 1f, 3f, 4f,
      value = draft, expanded = true, busy = true),
    ShellAccessibilityNode("button", "button", "Appearance", 1f, 20f, 3f, 4f,
      selected = true, checked = false, value = "Light", expanded = false),
    ShellAccessibilityNode("empty", "textField", "Search", 2f, 20f, 3f, 4f,
      value = ""),
    ShellAccessibilityNode("cleared", "textField", "Search", 3f, 20f, 3f, 4f),
    ShellAccessibilityNode("legacy", "button", "Back", 4f, 20f, 3f, 4f,
      disabled = true, checked = true),
    ShellAccessibilityNode("heading", "heading", "Reply", 0f, 30f, 10f, 5f,
      value = "Reply", busy = true),
  )
  val nodes = ShellAccessibilityNode.parse(json)
  checkEq(nodes, expectedNodes, "shell accessibility parses fields in screen order")
  val (field, button, empty, cleared, legacy) = nodes
  val heading = nodes.last()
  val cases = listOf(
    Triple(24, field, ShellAccessibilityText("$draft, Prompt", null, null, false, true, "Expanded, Busy")),
    Triple(26, field, ShellAccessibilityText(draft, null, "Prompt", false, true, "Expanded, Busy")),
    Triple(24, empty, ShellAccessibilityText("Search", null, null, false, true, null)),
    Triple(26, empty, ShellAccessibilityText("Search", null, "Search", true, true, null)),
    Triple(24, cleared, ShellAccessibilityText("Search", "Search", null, false, true, null)),
    Triple(26, cleared, ShellAccessibilityText("Search", "Search", null, false, true, null)),
    Triple(26, field.copy(disabled = true), ShellAccessibilityText(draft, null, "Prompt", false, false, "Expanded, Busy")),
    Triple(26, button, ShellAccessibilityText("Appearance", "Appearance", null, false, false, "Light, Collapsed, Not checked")),
    Triple(26, legacy, ShellAccessibilityText("Back", "Back", null, false, false, null)),
    Triple(26, heading, ShellAccessibilityText("Reply", "Reply", null, false, false, "Busy")),
  )
  for ((sdk, node, expected) in cases) {
    checkEq(node.accessibilityText(sdk), expected, "shell accessibility speech for ${node.id} on API $sdk")
  }
  checkEq(nodes.filter { it.clickable }.map { it.id }, listOf("field", "button", "empty", "cleared"),
    "shell accessibility preserves clickability for busy and disabled nodes")
  val checkedBusy = nodes.single { it.id == "legacy" }.copy(busy = true)
  checkEq(checkedBusy.accessibilityText(26).stateDescription, "Busy, Checked", "busy preserves checked speech")
  val noNodes = """{"id":"field","role":"textField","name":"Prompt","bounds":{"x":0,"y":0,"width":1,"height":1}}"""
  val rejected = listOf(
    "no nodes map" to noNodes,
    "truncated snapshot" to json.dropLast(1),
    "depth 65" to """{"extra":${"[".repeat(65)}null${"]".repeat(65)},"nodes":{"field":$noNodes}}""",
    "truncated literal" to json.replace("\"busy\": true", "\"busy\": tru"),
    "trailing comma" to json.dropLast(1) + ",}",
    "invalid escape" to json.replace("草稿", "\\x"),
    "array root" to "[$json]",
    "trailing data" to "$json null",
  )
  for ((label, invalid) in rejected) {
    checkEq(ShellAccessibilityNode.parse(invalid), emptyList<ShellAccessibilityNode>(), "shell accessibility rejects $label")
  }
}

/** An export of the `host-jni` build only. */
object ShellWork {
  /** Whether a commit or a page load of the mounted workspace runs. */
  external fun nativeHasPendingWork(handle: Long): Boolean
}

fun main() {
  imeSyncActionChecks()
  documentSelectionHandleGeometryChecks()
  documentSelectionDragCrossoverAndCancelChecks()
  checkExportTTLAndPathWhitelist()
  shellAccessibilityTextChecks()
  // 1. Empty editor: commitText("AB", 1) persists and is readable via getTextBeforeCursor(2, 0).
  withHost { ic, ime ->
    checkEq(ic.commitText("AB", 1), true, "seq1 commitText")
    checkEq(ime.readText(), "AB", "seq1 text")
    checkEq(ic.getTextBeforeCursor(2, 0), "AB", "seq1 getTextBeforeCursor")
    checkEq(ime.selectionStart(), 2, "seq1 selStart")
    checkEq(ime.selectionEnd(), 2, "seq1 selEnd")
    checkEq(ime.composingStart(), -1, "seq1 compStart")
    checkEq(ime.composingEnd(), -1, "seq1 compEnd")
  }

  // 2. Empty editor: setComposingText("ab", 1) -> deleteSurroundingText(1, 0) keeps "ab" & composing (0, 2).
  withHost { ic, ime ->
    checkEq(ic.setComposingText("ab", 1), true, "seq2 setComposingText")
    checkEq(ic.deleteSurroundingText(1, 0), true, "seq2 deleteSurroundingText")
    checkEq(ime.readText(), "ab", "seq2 text")
    checkEq(ic.getTextBeforeCursor(2, 0), "ab", "seq2 getTextBeforeCursor")
    checkEq(ime.selectionStart(), 2, "seq2 selStart")
    checkEq(ime.selectionEnd(), 2, "seq2 selEnd")
    checkEq(ime.composingStart(), 0, "seq2 compStart")
    checkEq(ime.composingEnd(), 2, "seq2 compEnd")
  }

  // 3. "x" + setComposingText("ab", 1) -> deleteSurroundingText(1, 0) -> commitText("中", 1).
  withHost { ic, ime ->
    checkEq(ic.commitText("x", 1), true, "seq3 commit x")
    checkEq(ic.setComposingText("ab", 1), true, "seq3 composing ab")
    checkEq(ic.deleteSurroundingText(1, 0), true, "seq3 delete before composing")
    checkEq(ime.readText(), "ab", "seq3 text after delete")
    checkEq(ime.composingStart(), 0, "seq3 compStart after delete")
    checkEq(ime.composingEnd(), 2, "seq3 compEnd after delete")
    checkEq(ic.commitText("中", 1), true, "seq3 commit 中")
    checkEq(ime.readText(), "中", "seq3 text after commit")
    checkEq(ic.getTextBeforeCursor(1, 0), "中", "seq3 getTextBeforeCursor")
    checkEq(ime.selectionStart(), 1, "seq3 selStart")
    checkEq(ime.selectionEnd(), 1, "seq3 selEnd")
    checkEq(ime.composingStart(), -1, "seq3 compStart")
    checkEq(ime.composingEnd(), -1, "seq3 compEnd")
  }

  // 4. Negative deleteSurroundingText(-1, 1) and (1, -1) on "a😀b" return false with zero mutation.
  withHost { ic, ime ->
    checkEq(ic.commitText("a😀b", 1), true, "seq4 commit emoji")
    checkEq(ic.deleteSurroundingText(-1, 1), false, "seq4 negative before")
    checkEq(ic.deleteSurroundingText(1, -1), false, "seq4 negative after")
    checkEq(ime.readText(), "a😀b", "seq4 unchanged text")
  }

  // 5. Emoji surrogate-pair boundary: "a😀b" -> setSelection(3, 3) -> deleteSurroundingText(1, 0) => "ab".
  withHost { ic, ime ->
    checkEq(ic.commitText("a😀b", 1), true, "seq5 commit emoji")
    checkEq(ic.setSelection(3, 3), true, "seq5 setSelection after emoji")
    checkEq(ic.deleteSurroundingText(1, 0), true, "seq5 delete emoji")
    checkEq(ime.readText(), "ab", "seq5 text")
    checkEq(ic.getTextBeforeCursor(2, 0), "a", "seq5 before cursor")
    checkEq(ic.getTextAfterCursor(2, 0), "b", "seq5 after cursor")
    checkEq(ime.selectionStart(), 1, "seq5 selStart")
    checkEq(ime.selectionEnd(), 1, "seq5 selEnd")
    checkEq(ic.setSelection(0, 1), true, "seq5 select a")
    checkEq(ic.getSelectedText(0), "a", "seq5 getSelectedText")
  }

  // 6. setComposingRegion: mark, commit over region, clear with empty range, normalize reversed range.
  withHost { ic, ime ->
    checkEq(ic.commitText("AB", 1), true, "seq6 commit AB")
    checkEq(ic.setComposingRegion(0, 1), true, "seq6 setComposingRegion(0, 1)")
    checkEq(ime.composingStart(), 0, "seq6 compStart")
    checkEq(ime.composingEnd(), 1, "seq6 compEnd")
    checkEq(ime.selectionStart(), 2, "seq6 selStart unchanged")
    checkEq(ic.commitText("X", 1), true, "seq6 commit X over composing")
    checkEq(ime.readText(), "XB", "seq6 text XB")
    checkEq(ime.selectionStart(), 1, "seq6 cursor 1")
    checkEq(ime.composingStart(), -1, "seq6 composing cleared")
    checkEq(ime.composingEnd(), -1, "seq6 composing end cleared")
    checkEq(ic.setComposingRegion(2, 0), true, "seq6 reversed setComposingRegion(2, 0)")
    checkEq(ime.composingStart(), 0, "seq6 normalized compStart")
    checkEq(ime.composingEnd(), 2, "seq6 normalized compEnd")
    checkEq(ic.setComposingRegion(1, 1), true, "seq6 empty setComposingRegion(1, 1)")
    checkEq(ime.composingStart(), -1, "seq6 cleared compStart")
    checkEq(ime.composingEnd(), -1, "seq6 cleared compEnd")
  }

  // 7. deleteSurroundingTextInCodePoints backward and forward over emoji surrogate pair.
  withHost { ic, ime ->
    checkEq(ic.commitText("a😀b", 1), true, "seq7 commit emoji")
    checkEq(ic.setSelection(3, 3), true, "seq7 setSelection(3, 3)")
    checkEq(ic.deleteSurroundingTextInCodePoints(1, 0), true, "seq7 delete backward code point")
    checkEq(ime.readText(), "ab", "seq7 text after backward delete")
    checkEq(ic.getTextBeforeCursor(2, 0), "a", "seq7 before cursor")
    checkEq(ic.getTextAfterCursor(2, 0), "b", "seq7 after cursor")
    checkEq(ime.selectionStart(), 1, "seq7 selStart")
    checkEq(ime.selectionEnd(), 1, "seq7 selEnd")
  }
  withHost { ic, ime ->
    checkEq(ic.commitText("a😀b", 1), true, "seq7b commit emoji")
    checkEq(ic.setSelection(1, 1), true, "seq7b setSelection(1, 1)")
    checkEq(ic.deleteSurroundingTextInCodePoints(0, 1), true, "seq7b delete forward code point")
    checkEq(ime.readText(), "ab", "seq7b text after forward delete")
    checkEq(ime.selectionStart(), 1, "seq7b selStart")
    checkEq(ime.selectionEnd(), 1, "seq7b selEnd")
  }

  // 8. replaceText clears composing and unsupported write entrypoints return false with zero mutation.
  withHost { ic, ime ->
    checkEq(ic.commitText("hello", 1), true, "seq8 commit hello")
    checkEq(ic.setComposingRegion(0, 2), true, "seq8 setComposingRegion(0, 2)")
    checkEq(ic.replaceText(1, 4, "i", 1, null), true, "seq8 replaceText")
    checkEq(ime.readText(), "hio", "seq8 text hio")
    checkEq(ime.composingStart(), -1, "seq8 composing cleared")
    checkEq(ime.composingEnd(), -1, "seq8 composing end cleared")
    checkEq(ime.selectionStart(), 2, "seq8 selStart 2")
    checkEq(ime.selectionEnd(), 2, "seq8 selEnd 2")
    checkEq(ic.commitCorrection(null), false, "seq8 commitCorrection unsupported")
    checkEq(ic.commitCompletion(null), false, "seq8 commitCompletion unsupported")
    checkEq(ic.performContextMenuAction(0), false, "seq8 performContextMenuAction unsupported")
    checkEq(ic.sendKeyEvent(null), false, "seq8 sendKeyEvent unsupported")
    checkEq(ime.readText(), "hio", "seq8 unchanged text after unsupported calls")
    checkEq(ime.selectionStart(), 2, "seq8 unchanged selStart")
    checkEq(ime.selectionEnd(), 2, "seq8 unchanged selEnd")
  }

  // 9. Int.MAX_VALUE, zero, and negative length cursor queries do not overflow.
  withHost { ic, _ ->
    checkEq(ic.commitText("AB", 1), true, "seq9 commit AB")
    checkEq(ic.setSelection(1, 1), true, "seq9 setSelection(1, 1)")
    checkEq(ic.getTextAfterCursor(Int.MAX_VALUE, 0), "B", "seq9 after Int.MAX_VALUE")
    checkEq(ic.getTextBeforeCursor(Int.MAX_VALUE, 0), "A", "seq9 before Int.MAX_VALUE")
    checkEq(ic.getTextAfterCursor(0, 0), "", "seq9 after 0")
    checkEq(ic.getTextAfterCursor(-5, 0), "", "seq9 after -5")
    checkEq(ic.getTextBeforeCursor(0, 0), "", "seq9 before 0")
    checkEq(ic.getTextBeforeCursor(-5, 0), "", "seq9 before -5")
  }

  // 10. Closing an InputConnection finishes active composing so a reopened connection appends cleanly.
  val reconnectHandle = NativeBridge.nativeCreateHost()
  checkEq(reconnectHandle != 0L, true, "seq10 nativeCreateHost returned non-zero handle")
  try {
    val ime = AffineImeController { reconnectHandle }
    val ic1 = AffineSurfaceView.createInputConnection({ reconnectHandle })
    checkEq(ic1.commitText("AB", 1), true, "seq10 commit AB")
    checkEq(ic1.setComposingRegion(0, 1), true, "seq10 setComposingRegion(0, 1)")
    ic1.closeConnection()
    checkEq(ime.composingStart(), -1, "seq10 compStart after closeConnection")
    checkEq(ime.composingEnd(), -1, "seq10 compEnd after closeConnection")
    checkEq(ime.readText(), "AB", "seq10 text after closeConnection")
    checkEq(ime.selectionStart(), 2, "seq10 selStart after closeConnection")
    checkEq(ime.selectionEnd(), 2, "seq10 selEnd after closeConnection")

    val ic2 = AffineSurfaceView.createInputConnection({ reconnectHandle })
    checkEq(ic2.commitText("X", 1), true, "seq10 commit X on reopened connection")
    checkEq(ime.readText(), "ABX", "seq10 text ABX")
    checkEq(ic2.getTextBeforeCursor(3, 0), "ABX", "seq10 getTextBeforeCursor ABX")
    checkEq(ime.selectionStart(), 3, "seq10 selStart 3")
    checkEq(ime.selectionEnd(), 3, "seq10 selEnd 3")
  } finally {
    NativeBridge.nativeDestroyHost(reconnectHandle)
  }

  // 11. S2 Surface lifecycle: detached ticks return 0, pending frame survives surfaceDestroyed.
  val surfaceHandle = NativeBridge.nativeCreateHost()
  try {
    checkEq(NativeBridge.nativeIsSurfaceReady(surfaceHandle), false, "seq11 initial surface not ready")
    checkEq(NativeBridge.nativeOnFrameTick(surfaceHandle, 16_000_000L), 0, "seq11 detached tick 0")
    NativeBridge.nativeOnSurfaceChanged(surfaceHandle, 1, 1080, 2400)
    checkEq(NativeBridge.nativeIsSurfaceReady(surfaceHandle), false, "seq11 unbound surface not ready")
    NativeBridge.nativeOnSurfaceDestroyed(surfaceHandle)
    checkEq(NativeBridge.nativeHasPendingFrame(surfaceHandle), true, "seq11 pending frame preserved")
  } finally {
    NativeBridge.nativeDestroyHost(surfaceHandle)
  }

  // 12. S2 Legacy localStorage probe scripts actively hook indexedDB.open & deleteDatabase,
  //     use real 0.27.5 allowlist keys, enforce zero-IDB import, allowlist-only SQLite WAL co-storage,
  //     and rollback write-back with both setEntries and removeKeys.
  checkEq(LegacyLocalStorageProbe.isAllowedKey("affine-local-workspace"), true, "seq12 allow affine-local-workspace")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("global-state:serverConfig:self-host"), true, "seq12 allow serverConfig")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("global-state:cloud-auth"), true, "seq12 allow global-state auth")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("global-state:cloud-workspace:acct-1"), true, "seq12 allow cloud-workspace cache")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("global-state:selfhosted-workspace-s1:acct-1"), true, "seq12 allow selfhosted-workspace cache")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("affine-flag:enable_ai"), true, "seq12 allow affine-flag")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("affine_theme"), false, "seq12 reject fictional affine_theme")
  checkEq(LegacyLocalStorageProbe.isAllowedKey("affine_server_url"), false, "seq12 reject fictional affine_server_url")

  val captureJs = LegacyLocalStorageProbe.buildCaptureScript()
  checkEq(captureJs.contains("window.indexedDB"), true, "seq12 capture hooks window.indexedDB")
  checkEq(captureJs.contains("'open'"), true, "seq12 capture blocks indexedDB.open")
  checkEq(captureJs.contains("'deleteDatabase'"), true, "seq12 capture blocks indexedDB.deleteDatabase")
  val writeBackJs = LegacyLocalStorageProbe.buildWriteBackScript(
    setEntries = mapOf("affine-local-workspace" to "[\"ws-live\"]", "theme" to "dark"),
    removeKeys = listOf("last_workspace_id"),
  )
  checkEq(writeBackJs.contains("window.localStorage.setItem"), true, "seq12 writeback uses localStorage.setItem")
  checkEq(writeBackJs.contains("window.localStorage.removeItem"), true, "seq12 writeback uses localStorage.removeItem")
  checkEq(writeBackJs.contains("'deleteDatabase'"), true, "seq12 writeback blocks indexedDB.deleteDatabase")
  checkEq(writeBackJs.contains("AFFINE_WRITEBACK_REMOVE_FORBIDDEN"), true, "seq12 writeback has inline JS allowlist guard")

  // Non-allowlisted removeKeys must throw immediately in buildWriteBackScript before touching localStorage.
  var rejectedRemoveThrew = false
  try {
    LegacyLocalStorageProbe.buildWriteBackScript(
      setEntries = mapOf("theme" to "dark"),
      removeKeys = listOf("unrelated.pref"),
    )
  } catch (_: IllegalArgumentException) {
    rejectedRemoveThrew = true
  }
  checkEq(rejectedRemoveThrew, true, "seq12 non-allowlisted removeKeys rejected by buildWriteBackScript")

  val tmpDir = Files.createTempDirectory("affine-s2-android-parity").toFile()
  val s2Handle = NativeBridge.nativeCreateHost()
  try {
    // Seed a deleted residual .db file on disk (must NEVER be resurrected).
    val residualDir = File(tmpDir, "workspaces/workspace/local")
    residualDir.mkdirs()
    File(residualDir, "ws-deleted.db").writeBytes(byteArrayOf(1, 2, 3))

    // Un-imported host rejects local workspace open and blocks default workspace creation.
    checkEq(
      NativeBridge.nativeConnectWorkspace(s2Handle, tmpDir.absolutePath, "local", "ws-live"),
      null,
      "seq12 un-imported host blocks local workspace open",
    )
    checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(s2Handle), false, "seq12 pending blocks default")
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, "null", ""),
      false,
      "seq12 null probe rejected",
    )
    checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(s2Handle), false, "seq12 failed probe blocks default")

    // Any IDB touch, non-allowlisted entry, or missing allowlisted entry is rejected.
    val idbViolated = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"ws-live\"]"},"idbTouchCount":1}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, idbViolated, ""),
      false,
      "seq12 idbTouchCount>0 rejected",
    )
    val badKeySentinel = """{"origin":"https://localhost","length":1,"keys":["affine_theme"],"entries":{"affine_theme":"dark"},"idbTouchCount":0}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, badKeySentinel, ""),
      false,
      "seq12 fictional key in entries rejected",
    )
    val missingEntrySentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{},"idbTouchCount":0}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, missingEntrySentinel, ""),
      false,
      "seq12 allowlisted key missing from entries rejected",
    )

    // Genuine fresh install with unrelated Capacitor/a11y noise keys filtered through Rust JNI.
    val rawFreshWithNoise = """{"origin":"https://localhost","length":2,"keys":["CapacitorStorage.foo","ally-supports-cache"],"entries":{"CapacitorStorage.foo":"bar","ally-supports-cache":"1"},"idbTouchCount":0}"""
    val freshWithNoise = LegacyLocalStorageProbe.filterSnapshotEntries(rawFreshWithNoise)!!
    checkEq(freshWithNoise.contains(""""entries":{}"""), true, "seq12 pure noise entries stripped to {}")
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, freshWithNoise, ""),
      true,
      "seq12 fresh sentinel with noise accepted",
    )
    checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(s2Handle), true, "seq12 fresh with noise allows default")

    // Existing user who deleted all local workspaces ("affine-local-workspace": "[]") -> Imported, NOT FreshInstall.
    val deletedAllSentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[]"},"idbTouchCount":0}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, deletedAllSentinel, ""),
      true,
      "seq12 deleted-all sentinel accepted",
    )
    checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(s2Handle), false, "seq12 deleted-all blocks default")

    // Mixed 1 allowlisted key + 1 unrelated noise key filtered through Rust JNI.
    val rawMixedNoise = """{"origin":"https://localhost","length":2,"keys":["affine-local-workspace","__cap_noise__"],"entries":{"affine-local-workspace":"[\"ws-live\"]","__cap_noise__":"junk"},"idbTouchCount":0}"""
    val mixedNoiseSentinel = LegacyLocalStorageProbe.filterSnapshotEntries(rawMixedNoise)!!
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, mixedNoiseSentinel, ""),
      true,
      "seq12 mixed allowlisted+noise sentinel accepted",
    )
    checkEq(
      NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(s2Handle),
      """["ws-live"]""",
      "seq12 mixed sentinel workspace ids",
    )
    val rawReadbackWithNoise = """{"origin":"https://localhost","length":2,"keys":["__cap_noise__","affine-local-workspace"],"entries":{"__cap_noise__":"junk","affine-local-workspace":"[\"ws-live\"]"},"removedKeys":[],"verified":true,"idbTouchCount":0}"""
    val filteredReadback = LegacyLocalStorageProbe.filterSnapshotEntries(rawReadbackWithNoise)!!
    checkEq(
      NativeBridge.nativeVerifyLegacyWriteBack(
        """{"affine-local-workspace":"[\"ws-live\"]"}""",
        "[]",
        filteredReadback,
      ),
      true,
      "seq12 filtered mixed rollback readback verified",
    )

    // Upgrade payload with allowlisted workspace IDs, dynamic keys, and 1 unrelated noise key (length=4, keys.len=4).
    val upgradeSentinel = """{"origin":"https://localhost","length":4,"keys":["__cap_noise__","affine-local-workspace","global-state:serverConfig:self-host","theme"],"entries":{"affine-local-workspace":"[\"ws-live\"]","global-state:serverConfig:self-host":"{\"url\":\"https://self.example\"}","theme":"dark"},"removedKeys":["last_workspace_id"],"idbTouchCount":0}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(s2Handle, upgradeSentinel, ""),
      true,
      "seq12 upgrade sentinel accepted",
    )
    checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(s2Handle), false, "seq12 upgrade blocks default")
    checkEq(
      NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(s2Handle),
      """["ws-live"]""",
      "seq12 allowlisted workspace ids",
    )

    // F1: deleted residual .db is rejected; allowlisted workspace & userspace connect in place.
    checkEq(
      NativeBridge.nativeConnectWorkspace(s2Handle, tmpDir.absolutePath, "local", "ws-deleted"),
      null,
      "seq12 deleted workspace rejected (zero resurrection)",
    )
    val wsKey = NativeBridge.nativeConnectWorkspace(s2Handle, tmpDir.absolutePath, "local", "ws-live")
    checkEq(wsKey != null, true, "seq12 allowlisted workspace connected")
    val emptyUpdateB64 = Rfc4648Base64.encode(byteArrayOf(0, 0))
    val pushedTs = NativeBridge.nativeStoragePushUpdateB64(
      s2Handle,
      wsKey!!,
      "doc-1",
      emptyUpdateB64,
      1_795_597_759_000L,
    )
    checkEq(pushedTs >= 1_795_597_759_000L, true, "seq12 sqlite push_update persisted")
    checkEq(NativeBridge.nativeStorageGetDocB64(s2Handle, wsKey, "doc-1"), emptyUpdateB64, "seq12 sqlite get_doc roundtrip")
    checkEq(NativeBridge.nativeStorageCheckpoint(s2Handle, wsKey), true, "seq12 sqlite checkpoint")

    // Cloud workspace (peer != "local") opens directly without membership in affine-local-workspace.
    val cloudWsKey = NativeBridge.nativeConnectWorkspace(
      s2Handle,
      tmpDir.absolutePath,
      "https://app.affine.pro",
      "ws-cloud-99",
    )
    checkEq(cloudWsKey != null, true, "seq12 cloud workspace connected")
    checkEq(
      File(tmpDir, "workspaces/workspace/https_app.affine.pro/ws-cloud-99.db").exists(),
      true,
      "seq12 cloud workspace db path matches 0.27.5 sanitization",
    )

    val userKey = NativeBridge.nativeOpenUserspace(
      s2Handle,
      tmpDir.absolutePath,
      "https://app.affine.pro/",
      "user-1",
    )
    checkEq(userKey != null, true, "seq12 userspace connected")
    checkEq(
      File(tmpDir, "workspaces/userspace/https_app.affine.pro/user-1.db").exists(),
      true,
      "seq12 userspace db path matches 0.27.5 sanitization",
    )
    // Simulate MainActivity.onStop() non-blocking PASSIVE checkpoint across all open DBs.
    checkEq(
      NativeBridge.nativeStorageCheckpointAllPassive(s2Handle),
      3,
      "seq12 checkpointAllPassive covers local + cloud workspace + userspace",
    )
    checkEq(NativeBridge.nativeStorageClose(s2Handle, wsKey), true, "seq12 sqlite close")
    checkEq(NativeBridge.nativeStorageClose(s2Handle, cloudWsKey!!), true, "seq12 cloud ws close")
    checkEq(NativeBridge.nativeStorageClose(s2Handle, userKey!!), true, "seq12 userspace close")

    // 12b. AndroidBootstrapCoordinator end-to-end: mount legacy DB -> read doc -> onStop checkpoint,
    //      plus empty-list zero mounts and corrupt raw string preservation.
    val bootHandle = NativeBridge.nativeCreateHost()
    try {
      val coordinator = AndroidBootstrapCoordinator({ bootHandle }, { tmpDir.absolutePath })
      val bootUpgrade = coordinator.completeWithProbePayload(upgradeSentinel)
      checkEq(bootUpgrade.imported, true, "seq12b bootstrap imported")
      checkEq(bootUpgrade.connectedWorkspaceKeys.size, 1, "seq12b mounted 1 allowlisted workspace")
      val mountedKey = bootUpgrade.connectedWorkspaceKeys[0]
      checkEq(
        NativeBridge.nativeStorageGetDocB64(bootHandle, mountedKey, "doc-1"),
        emptyUpdateB64,
        "seq12b bootstrap read existing doc from mounted DB",
      )
      checkEq(
        NativeBridge.nativeStorageCheckpointAllPassive(bootHandle),
        1,
        "seq12b onStop passive checkpoint hit mounted DB",
      )

      // Empty list -> zero mounts, evicts previously mounted local DB, and rollback emits "[]" (canCreateDefault=false).
      val bootEmpty = coordinator.completeWithProbePayload(deletedAllSentinel)
      checkEq(bootEmpty.imported, true, "seq12b empty list imported")
      checkEq(bootEmpty.connectedWorkspaceKeys.isEmpty(), true, "seq12b empty list zero mounts")
      checkEq(NativeBridge.nativeStorageCheckpointAllPassive(bootHandle), 0, "seq12b evicted old local DB")
      val emptyWriteback = NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle)
      checkEq(emptyWriteback != null && emptyWriteback.contains("\"affine-local-workspace\":\"[]\""), true, "seq12b empty imported list emits []")
      checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(bootHandle), false, "seq12b empty imported list canCreateDefault=false")

      // True FreshInstall (missing affine-local-workspace key) -> rollback emits empty setEntries (canCreateDefault=true preserved).
      val freshEmptySentinel = """{"origin":"https://localhost","length":0,"keys":[],"entries":{},"idbTouchCount":0}"""
      val bootFresh = coordinator.completeWithProbePayload(freshEmptySentinel)
      checkEq(bootFresh.imported, true, "seq12b fresh install imported")
      checkEq(NativeBridge.nativeCanCreateDefaultWorkspace(bootHandle), true, "seq12b fresh install canCreateDefault=true")
      val freshWriteback = NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle)
      checkEq(freshWriteback != null && !freshWriteback.contains("affine-local-workspace"), true, "seq12b fresh install writeback omits affine-local-workspace")

      // Corrupt affine-local-workspace JSON -> zero mounts & preserves raw "{broken" string.
      val corruptWsSentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"{broken"},"idbTouchCount":0}"""
      val bootCorrupt = coordinator.completeWithProbePayload(corruptWsSentinel)
      checkEq(bootCorrupt.imported, true, "seq12b corrupt list imported safely")
      checkEq(bootCorrupt.connectedWorkspaceKeys.isEmpty(), true, "seq12b corrupt list zero mounts")
      checkEq(bootCorrupt.isComplete, true, "seq12b corrupt list has zero failed allowlist ids")
      checkEq(bootCorrupt.preservedLocalWorkspaceRaw, "{broken", "seq12b corrupt raw string preserved")

      // Partial mount failure: ["ws-ok", "../bad-id"] exposes failedWorkspaceIds,
      // gates rollback write-back, and pruning the allowlist to ["ws-ok"] + retry lifts the gate.
      val partialFailSentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"ws-ok\",\"../bad-id\"]"},"idbTouchCount":0}"""
      val bootPartial = coordinator.completeWithProbePayload(partialFailSentinel)
      checkEq(bootPartial.imported, true, "seq12b partial failure still imported")
      checkEq(bootPartial.connectedWorkspaceKeys.size, 1, "seq12b healthy ws-ok mounted")
      checkEq(bootPartial.connectedWorkspaceKeys[0].contains("ws-ok"), true, "seq12b mounted key is ws-ok")
      checkEq(bootPartial.failedWorkspaceIds, listOf("../bad-id"), "seq12b failedWorkspaceIds recorded")
      checkEq(bootPartial.isComplete, false, "seq12b partial failure isComplete=false")
      checkEq(
        NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle),
        null,
        "seq12b rollback writeback gated while mount failure unresolved",
      )

      // Update allowlist to ["ws-ok"] and retry: ws-ok stays alive, obsolete ../bad-id pruned, writeback unblocked.
      val fixedAllowlistSentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"ws-ok\"]"},"idbTouchCount":0}"""
      checkEq(
        NativeBridge.nativeImportLegacyLocalStorageProbe(bootHandle, fixedAllowlistSentinel, ""),
        true,
        "seq12b updated allowlist imported",
      )
      val bootPruned = coordinator.retryFailedWorkspaces(bootPartial)
      checkEq(bootPruned.isComplete, true, "seq12b pruned retry isComplete=true")
      checkEq(bootPruned.failedWorkspaceIds.isEmpty(), true, "seq12b obsolete failed id dropped")
      checkEq(bootPruned.connectedWorkspaceKeys.size, 1, "seq12b ws-ok handle preserved")
      val unblockedPlan = NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle)
      checkEq(unblockedPlan != null && unblockedPlan.contains("ws-ok"), true, "seq12b writeback gate lifted")

      // Retryable mount failure: block ws-retry.db with a directory, fail once, remove dir, retry -> isComplete=true.
      val blockingDbDir = File(tmpDir, "workspaces/workspace/local/ws-retry.db")
      blockingDbDir.mkdirs()
      val retrySentinel = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"ws-ok\",\"ws-retry\"]"},"idbTouchCount":0}"""
      val bootBeforeRetry = coordinator.completeWithProbePayload(retrySentinel)
      checkEq(bootBeforeRetry.imported, true, "seq12b retryable imported")
      checkEq(bootBeforeRetry.connectedWorkspaceKeys.size, 1, "seq12b ws-ok connected before retry")
      checkEq(bootBeforeRetry.failedWorkspaceIds, listOf("ws-retry"), "seq12b ws-retry failed while blocked")
      checkEq(bootBeforeRetry.isComplete, false, "seq12b before retry isComplete=false")
      checkEq(NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle), null, "seq12b blocked writeback while ws-retry failing")
      blockingDbDir.deleteRecursively()
      val bootAfterRetry = coordinator.retryFailedWorkspaces(bootBeforeRetry)
      checkEq(bootAfterRetry.isComplete, true, "seq12b after retry isComplete=true")
      checkEq(bootAfterRetry.failedWorkspaceIds.isEmpty(), true, "seq12b failedWorkspaceIds empty after retry")
      checkEq(bootAfterRetry.connectedWorkspaceKeys.size, 2, "seq12b both workspaces connected after retry")
      checkEq(NativeBridge.nativePlanLegacyLocalStorageWriteBack(bootHandle) != null, true, "seq12b writeback allowed after retry")
    } finally {
      NativeBridge.nativeDestroyHost(bootHandle)
    }

    // Rollback write-back verification with setEntries + removeKeys (and forbidding removing affine-local-workspace).
    val expectedSet = """{"affine-local-workspace":"[\"ws-live\"]","theme":"dark"}"""
    val expectedRemove = """["last_workspace_id"]"""
    checkEq(
      NativeBridge.nativeVerifyLegacyWriteBack(expectedSet, expectedRemove, upgradeSentinel),
      true,
      "seq12 rollback writeback verified with removeKeys",
    )
    checkEq(
      NativeBridge.nativeVerifyLegacyWriteBack(expectedSet, """["affine-local-workspace"]""", upgradeSentinel),
      false,
      "seq12 forbid removing affine-local-workspace",
    )

    // 13. Pure-Kotlin RFC 4648 Base64 (API 24 + JVM), DataStore `v1:` AES-GCM seal/open with
    //     Keystore statuses (a key out of reach is unavailable, never corrupt), and
    //     installationId persistence that never overwrites a corrupt DataStore.
    val sampleBytes = ByteArray(256) { it.toByte() }
    checkEq(Rfc4648Base64.decode(Rfc4648Base64.encode(sampleBytes)).contentEquals(sampleBytes), true, "seq13 base64 0..255 roundtrip")
    checkEq(Rfc4648Base64.encode(byteArrayOf()), "", "seq13 base64 empty")
    checkEq(Rfc4648Base64.encode("f".toByteArray()), "Zg==", "seq13 base64 1-byte")
    checkEq(Rfc4648Base64.encode("fo".toByteArray()), "Zm8=", "seq13 base64 2-byte")
    checkEq(Rfc4648Base64.encode("foo".toByteArray()), "Zm9v", "seq13 base64 3-byte")

    val sharedKeys = InMemoryAesKeyProvider()
    val cipher = AuthTokenCipher(keyProvider = sharedKeys, explicitIvForJvm = true)
    val (sealStatus, sealed) = cipher.seal("https://app.affine.pro", "secret-record".toByteArray())
    val envelope = String(sealed, StandardCharsets.UTF_8)
    checkEq(sealStatus, AuthTokenCipher.KEYSTORE_OK, "seq13 seal status")
    checkEq(NativeBridge.nativeValidateV1Ciphertext(envelope), true, "seq13 sealed envelope is v1:")
    checkEq(envelope.contains("secret-record"), false, "seq13 envelope hides the plaintext")
    checkEq(cipher.open("https://app.affine.pro", envelope), OpenResult.Plaintext("secret-record"), "seq13 open roundtrip")
    val tampered = envelope.substring(0, envelope.length - 4) + "AAA="
    checkEq(cipher.open("https://app.affine.pro", tampered), OpenResult.Corrupt, "seq13 tampered tag is corrupt")
    checkEq(cipher.open("https://app.affine.pro", "v1:bad"), OpenResult.Corrupt, "seq13 malformed envelope is corrupt")
    val lockedCipher = AuthTokenCipher(
      keyProvider = object : SecretKeyProvider {
        override fun getOrCreateKey(alias: String) = throw java.security.KeyStoreException("Direct Boot")
      },
      explicitIvForJvm = true,
    )
    checkEq(lockedCipher.seal("https://app.affine.pro", byteArrayOf(1)).first, AuthTokenCipher.KEYSTORE_UNAVAILABLE, "seq13 locked seal is unavailable")
    checkEq(lockedCipher.open("https://app.affine.pro", envelope), OpenResult.Unavailable, "seq13 locked open is unavailable")

    val store = AuthSessionStore(tmpDir.absolutePath)
    checkEq(store.getOrCreateInstallationId("inst-fixed-0275"), "inst-fixed-0275", "seq13 installationId persisted")
    checkEq(AuthSessionStore(tmpDir.absolutePath).getOrCreateInstallationId("inst-must-not-replace"), "inst-fixed-0275", "seq13 installationId reused")
    val corruptDir = Files.createTempDirectory("affine-s2-corrupt-ds").toFile()
    try {
      val dsFile = File(corruptDir, "datastore/auth-sessions.preferences_pb")
      dsFile.parentFile.mkdirs()
      val badBytes = byteArrayOf(-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1)
      dsFile.writeBytes(badBytes)
      var threwOnCorrupt = false
      try {
        AuthSessionStore(corruptDir.absolutePath).getOrCreateInstallationId("must-not-overwrite")
      } catch (_: IllegalStateException) {
        threwOnCorrupt = true
      }
      checkEq(threwOnCorrupt, true, "seq13 corrupt datastore throws instead of overwriting installationId")
      checkEq(dsFile.readBytes().contentEquals(badBytes), true, "seq13 corrupt datastore bytes untouched on disk")
    } finally {
      corruptDir.deleteRecursively()
    }

    // 14. Concurrent cold-start getOrCreateInstallationId returns one consistent UUID across racing threads.
    val raceDir = Files.createTempDirectory("affine-s2-inst-race").toFile()
    try {
      val ready = CountDownLatch(2)
      val go = CountDownLatch(1)
      val idA = AtomicReference<String?>(null)
      val idB = AtomicReference<String?>(null)
      val rt1 = Thread {
        ready.countDown()
        go.await()
        idA.set(AuthSessionStore(raceDir.absolutePath).getOrCreateInstallationId("uuid-a"))
      }
      val rt2 = Thread {
        ready.countDown()
        go.await()
        idB.set(AuthSessionStore(raceDir.absolutePath).getOrCreateInstallationId("uuid-b"))
      }
      rt1.start()
      rt2.start()
      ready.await()
      go.countDown()
      rt1.join()
      rt2.join()
      checkEq(idA.get() != null && idA.get() == idB.get(), true, "seq14 racing threads returned identical installationId")
      checkEq(idA.get() == "uuid-a" || idA.get() == "uuid-b", true, "seq14 installationId is one of the candidates")
      checkEq(
        AuthSessionStore(raceDir.absolutePath).getOrCreateInstallationId("uuid-c"),
        idA.get(),
        "seq14 persisted installationId matches racing winner",
      )
    } finally {
      raceDir.deleteRecursively()
    }

    // 15. Rust cloud runtime through CloudHostBridge against a loopback server: the one-time
    //     `0.27.5` DataStore import keeps the legacy entry, carries its persisted refresh attempt
    //     into the vault, and the Rust-owned refresh sends that same attempt ID.
    val cloudDir = Files.createTempDirectory("affine-s2-cloud").toFile()
    val server = ServerSocket(0, 16, java.net.InetAddress.getLoopbackAddress())
    try {
      val origin = "http://127.0.0.1:${server.localPort}"
      val legacyAttempt = "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d"
      val legacyJson = """{"version":1,"tokenType":"Bearer","accessToken":"acc-legacy","accessExpiresAt":1795597759000,"refreshToken":"ref-legacy","refreshExpiresAt":"2027-01-01T00:00:00.000Z","session":{"id":"sess-legacy","absoluteExpiresAt":"2027-06-01T00:00:00Z"}}"""
      val legacyKey = NativeBridge.nativeAuthTokenKey(origin)
      val legacyEnvelope = cipher.encrypt(origin, legacyJson)
      checkEq(NativeBridge.nativeDataStoreSetString(cloudDir.absolutePath, legacyKey, legacyEnvelope), true, "seq15 seed legacy entry")
      val digest = java.security.MessageDigest.getInstance("SHA-256").digest("ref-legacy".toByteArray())
        .joinToString("") { "%02x".format(it) }
      val attemptKey = "auth-refresh-attempt:${NativeBridge.nativeCanonicalEndpoint(origin)}"
      checkEq(NativeBridge.nativeDataStoreSetString(cloudDir.absolutePath, attemptKey, "$digest|$legacyAttempt"), true, "seq15 seed legacy attempt")

      val requests = java.util.concurrent.LinkedBlockingQueue<Pair<String, Map<String, String>>>()
      val serverThread = Thread {
        while (!server.isClosed) {
          val client = runCatching { server.accept() }.getOrNull() ?: break
          client.use { socket ->
            val input = java.io.BufferedInputStream(socket.getInputStream())
            val requestLine = MiniWebSocket.readLine(input)
            val headers = linkedMapOf<String, String>()
            while (true) {
              val line = MiniWebSocket.readLine(input)
              if (line.isEmpty()) break
              val colon = line.indexOf(':')
              headers[line.substring(0, colon).trim().lowercase()] = line.substring(colon + 1).trim()
            }
            val length = headers["content-length"]?.toInt() ?: 0
            val body = ByteArray(length)
            var read = 0
            while (read < length) read += input.read(body, read, length - read)
            val (method, path) = requestLine.split(" ")
            requests.put(path to (headers + mapOf("method" to method, "body" to String(body, StandardCharsets.UTF_8))))
            val reply = when {
              path == "/api/auth/session" -> """{"user":{"id":"u1"}}"""
              path == "/api/oauth/preflight" -> """{"url":"https://accounts.example.com/auth?state=s1"}"""
              path == "/api/auth/session/refresh" -> """{"tokenType":"Bearer","accessToken":"acc-rotated","refreshToken":"ref-rotated","expiresIn":3600,"session":{"id":"sess-legacy","absoluteExpiresAt":"2027-06-01T00:00:00Z"}}"""
              else -> "{}"
            }
            val bytes = reply.toByteArray(StandardCharsets.UTF_8)
            val out = socket.getOutputStream()
            out.write("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n".toByteArray())
            out.write(bytes)
            out.flush()
          }
        }
      }.apply { isDaemon = true; start() }

      val events = java.util.concurrent.LinkedBlockingQueue<Pair<String, String>>()
      // Each page that `openBrowser` posts to the main thread, with the check that the main
      // thread runs before it opens the page.
      val opened = java.util.concurrent.LinkedBlockingQueue<Pair<String, () -> Boolean>>()
      val faultAfter = AtomicInteger(-1)
      val bridgeCipher = AuthTokenCipher(
        keyProvider = object : SecretKeyProvider {
          override fun getOrCreateKey(alias: String): javax.crypto.SecretKey {
            if (faultAfter.getAndDecrement() == 0) throw SecurityException("Keystore provider failed")
            return sharedKeys.getOrCreateKey(alias)
          }
        },
        explicitIvForJvm = true,
      )
      val bridge = CloudHostBridge.start(
        filesDir = cloudDir.absolutePath,
        installationId = "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d",
        deviceName = "Parity JVM",
        cipher = bridgeCipher,
        openBrowser = { url, current -> opened.put(url to current) },
        onEvent = { type, json -> events.put(type to json) },
      )!!
      fun nextEvent(type: String): String {
        while (true) {
          val (seen, json) = checkNotNull(events.poll(10, TimeUnit.SECONDS)) { "Missing cloud event $type" }
          if (seen == type) return json
        }
      }
      for ((successfulKeyReads, call) in listOf(0 to "open", 1 to "seal")) {
        faultAfter.set(successfulKeyReads)
        checkEq(bridge.restore(), true, "seq15 restore before Keystore $call failure")
        val error = nextEvent("error")
        checkEq(NativeBridge.nativeExtractJsonStringField(error, "command"), "restore", "seq15 $call failure completes")
        if (call == "seal") checkEq(requests.take().first, "/api/auth/session", "seq15 seal follows HTTP")
      }
      faultAfter.set(-1)
      checkEq(bridge.restore(), true, "seq15 restore accepted")
      val restored = nextEvent("account")
      checkEq(NativeBridge.nativeExtractJsonStringField(restored, "access"), "active", "seq15 imported account is active")
      checkEq(NativeBridge.nativeExtractJsonStringField(restored, "userId"), "u1", "seq15 imported account user")
      val (importPath, importHeaders) = requests.take()
      checkEq(importPath to importHeaders["method"], "/api/auth/session" to "GET", "seq15 import checks the account")
      checkEq(importHeaders["authorization"], "Bearer acc-legacy", "seq15 import sends the legacy token")
      checkEq(NativeBridge.nativeDataStoreGetString(cloudDir.absolutePath, legacyKey), legacyEnvelope, "seq15 legacy entry stays for rollback")

      val (restoreRefreshPath, restoreRefreshHeaders) = requests.take()
      checkEq(restoreRefreshPath to restoreRefreshHeaders["method"], "/api/auth/session/refresh" to "POST", "seq15 restore refresh")
      checkEq(restoreRefreshHeaders["x-affine-refresh-attempt"], legacyAttempt, "seq15 restore refresh reuses the persisted 0.27.5 attempt ID")
      checkEq(restoreRefreshHeaders["body"]?.contains("ref-legacy"), true, "seq15 restore refresh sends the legacy refresh token")
      checkEq(restoreRefreshHeaders.containsKey("authorization"), false, "seq15 restore refresh sends no bearer token")
      val (restoredSessionPath, restoredSessionHeaders) = requests.take()
      checkEq(restoredSessionPath to restoredSessionHeaders["method"], "/api/auth/session" to "GET", "seq15 restore refresh confirms the account")

      checkEq(bridge.refresh(origin, "u1"), true, "seq15 explicit refresh accepted")
      checkEq(NativeBridge.nativeExtractJsonStringField(nextEvent("account"), "access"), "active", "seq15 refreshed account is active")
      val (refreshPath, refreshHeaders) = requests.take()
      checkEq(refreshPath to refreshHeaders["method"], "/api/auth/session/refresh" to "POST", "seq15 explicit refresh")
      checkEq(refreshHeaders["body"]?.contains("ref-rotated"), true, "seq15 explicit refresh sends the rotated refresh token")
      checkEq(refreshHeaders.containsKey("authorization"), false, "seq15 explicit refresh sends no bearer token")
      val (refreshedSessionPath, refreshedSessionHeaders) = requests.take()
      checkEq(refreshedSessionPath to refreshedSessionHeaders["method"], "/api/auth/session" to "GET", "seq15 explicit refresh confirms the account")
      val vaultEntry = NativeBridge.nativeDataStoreGetString(cloudDir.absolutePath, "auth-vault:v1:$origin|u1") ?: ""
      checkEq(vaultEntry.contains("\"sealed\":\"v1:"), true, "seq15 vault entry is sealed")
      val tokens = listOf("acc-legacy", "ref-legacy", "acc-rotated", "ref-rotated")
      checkEq(tokens.any { vaultEntry.contains(it) }, false, "seq15 vault entry hides legacy and rotated tokens")

      // A sign-out with unsynced changes asks first, then keeps the session until the shell
      // stored its local copy. The vault keeps only a tombstone afterwards.
      checkEq(bridge.signOut(origin, "u1", 3L, 0), true, "seq15 sign-out accepted")
      checkEq(NativeBridge.nativeExtractJsonStringField(nextEvent("signOut"), "state"), "blocked", "seq15 unsynced changes block the sign-out")
      checkEq(bridge.signOut(origin, "u1", 3L, 2), true, "seq15 save-a-copy sign-out accepted")
      checkEq(NativeBridge.nativeExtractJsonStringField(nextEvent("saveLocalCopy"), "userId"), "u1", "seq15 shell asked to save a local copy")
      checkEq(NativeBridge.nativeExtractJsonStringField(nextEvent("signOut"), "state"), "savingLocalCopy", "seq15 session kept while the copy is saved")
      checkEq(bridge.completeLocalCopySignOut(origin, "u1"), true, "seq15 copy reported")
      checkEq(NativeBridge.nativeExtractJsonStringField(nextEvent("signOut"), "state"), "signedOut", "seq15 signed out after the copy")
      val tombstone = NativeBridge.nativeDataStoreGetString(cloudDir.absolutePath, "auth-vault:v1:$origin|u1") ?: ""
      checkEq(tombstone.contains("\"sealed\":null"), true, "seq15 vault keeps only a tombstone")
      checkEq(requests.isEmpty(), true, "seq15 consumes every request before seq16")

      // 16. Deep links: only `affine://authentication` reaches Rust, and a callback without a
      //     started sign-in is refused without echoing its payload.
      checkEq(CloudHostBridge.isAuthCallback("affine://authentication?method=oauth&payload=%7B%7D"), true, "seq16 auth callback")
      checkEq(CloudHostBridge.isAuthCallback("AFFINE://Authentication?x=1"), true, "seq16 case-insensitive callback")
      checkEq(CloudHostBridge.isAuthCallback("affine://share-inbox"), false, "seq16 share link")
      checkEq(CloudHostBridge.isAuthCallback("https://authentication/?method=oauth"), false, "seq16 web link")
      checkEq(CloudHostBridge.isAuthCallback("not a url"), false, "seq16 malformed link")
      checkEq(bridge.handleOpenUrl("affine://share-inbox"), false, "seq16 share link stays in the host")
      checkEq(
        bridge.handleOpenUrl("affine://authentication?method=oauth&payload=%7B%22code%22%3A%22secret-code%22%2C%22state%22%3A%22s%22%7D"),
        true,
        "seq16 callback reaches Rust",
      )
      val refused = nextEvent("error")
      checkEq(NativeBridge.nativeExtractJsonStringField(refused, "command"), "openUrl", "seq16 callback without sign-in refused")
      checkEq(refused.contains("secret-code"), false, "seq16 refusal never echoes the callback")
      checkEq(opened.isEmpty(), true, "seq16 no browser opened without a started sign-in")

      // A sign-in page that waits for the main thread when a cancel or a new start replaces its
      // attempt never opens. The page of the new start opens.
      for (replacement in listOf("cancel", "start")) {
        checkEq(bridge.startOAuth(origin, "Google"), true, "seq16 $replacement: start accepted")
        checkEq(requests.take().first, "/api/oauth/preflight", "seq16 $replacement: preflight")
        val (_, stale) = checkNotNull(opened.poll(10, TimeUnit.SECONDS)) { "Missing authorize before the $replacement" }
        if (replacement == "cancel") {
          checkEq(bridge.signIn(origin, 6, null), true, "seq16 cancel accepted")
        } else {
          checkEq(bridge.startOAuth(origin, "Google"), true, "seq16 new start accepted")
        }
        checkEq(stale(), false, "seq16 $replacement: the main thread opens no replaced page")
        if (replacement == "start") {
          checkEq(requests.take().first, "/api/oauth/preflight", "seq16 new start: preflight")
          val (_, fresh) = checkNotNull(opened.poll(10, TimeUnit.SECONDS)) { "Missing authorize of the new start" }
          checkEq(fresh(), true, "seq16 new start: the main thread opens the new page")
          checkEq(bridge.signIn(origin, 6, null), true, "seq16 cancel after the new start accepted")
        }
        while (NativeBridge.nativeExtractJsonStringField(nextEvent("signInStep"), "step") != "idle") {}
        checkEq(opened.isEmpty(), true, "seq16 $replacement: no other page")
      }
      bridge.close()
      bridge.join()
      checkEq(bridge.restore(), false, "seq16 closed runtime refuses commands")

      // Regression: `openAuthorize` passes `(origin, attempt)` and `CustomTabAuthTracker`
      // cancels dismissed or failed Custom Tab launches without cancelling callback or new attempts.
      val authorizeEvents = java.util.concurrent.LinkedBlockingQueue<String>()
      val openedAuth = java.util.concurrent.LinkedBlockingQueue<Triple<String?, Long?, () -> Boolean>>()
      val authTrackerBridge = CloudHostBridge.start(
        filesDir = cloudDir.absolutePath,
        installationId = "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d",
        deviceName = "Parity JVM",
        cipher = bridgeCipher,
        openBrowser = { _, _ -> },
        onEvent = { type, json -> if (type == "signInStep") authorizeEvents.put(json) },
        openAuthorize = { _, authOrigin, authAttempt, current ->
          openedAuth.put(Triple(authOrigin, authAttempt, current))
        },
      )!!
      fun nextAuthStep(expectedStep: String): String {
        while (true) {
          val json = checkNotNull(authorizeEvents.poll(10, TimeUnit.SECONDS)) { "Missing signInStep $expectedStep" }
          if (NativeBridge.nativeExtractJsonStringField(json, "step") == expectedStep) return json
        }
      }
      val tracker = CustomTabAuthTracker()
      // 1) Launch succeeds -> dismissed via onResume without callback -> cancels exact (origin, attempt).
      checkEq(authTrackerBridge.startOAuth(origin, "Google"), true, "seq16 tracker start 1")
      checkEq(requests.take().first, "/api/oauth/preflight", "seq16 tracker preflight 1")
      val (authOrigin1, authAttempt1, current1) = checkNotNull(openedAuth.poll(10, TimeUnit.SECONDS)) { "Missing openAuthorize 1" }
      checkEq(authOrigin1, origin, "seq16 openAuthorize passes origin")
      checkEq(authAttempt1, authTrackerBridge.currentAuthAttempt(), "seq16 openAuthorize passes current attempt")
      checkEq(current1(), true, "seq16 attempt 1 current before startActivity")
      tracker.begin(authOrigin1!!, authAttempt1!!)
      nextAuthStep("waiting_oauth")
      val cancelOrigin1 = tracker.consumeCancelOrigin(currentAttempt = { authTrackerBridge.currentAuthAttempt() })
      checkEq(cancelOrigin1, origin, "seq16 onResume without callback yields cancel origin")
      checkEq(authTrackerBridge.signIn(cancelOrigin1!!, 6, null), true, "seq16 tracker cancel 1 accepted")
      val idle1 = nextAuthStep("idle")
      checkEq(CloudHostBridge.authAttempt(idle1), authAttempt1, "seq16 idle preserves dismissed attempt")

      // 2) startActivity failure (`expectedAttempt`) triggers immediate cancel.
      checkEq(authTrackerBridge.startOAuth(origin, "Google"), true, "seq16 tracker start 2")
      checkEq(requests.take().first, "/api/oauth/preflight", "seq16 tracker preflight 2")
      val (authOrigin2, authAttempt2, _) = checkNotNull(openedAuth.poll(10, TimeUnit.SECONDS)) { "Missing openAuthorize 2" }
      tracker.begin(authOrigin2!!, authAttempt2!!)
      nextAuthStep("waiting_oauth")
      val failCancelOrigin = tracker.consumeCancelOrigin(
        currentAttempt = { authTrackerBridge.currentAuthAttempt() },
        expectedAttempt = authAttempt2,
      )
      checkEq(failCancelOrigin, origin, "seq16 startActivity failure yields cancel origin")
      checkEq(authTrackerBridge.signIn(failCancelOrigin!!, 6, null), true, "seq16 tracker cancel 2 accepted")
      checkEq(CloudHostBridge.authAttempt(nextAuthStep("idle")), authAttempt2, "seq16 idle preserves failed launch attempt")

      // 3) Callback received before onResume -> consumeCancelOrigin returns null (no spurious cancel).
      tracker.begin(origin, authTrackerBridge.currentAuthAttempt())
      tracker.onCallbackForwarded()
      checkEq(tracker.consumeCancelOrigin(currentAttempt = { authTrackerBridge.currentAuthAttempt() }), null, "seq16 forwarded callback clears pending")

      // 4) Newer attempt replaces pending launch -> consumeCancelOrigin returns null.
      val staleAttempt = authTrackerBridge.currentAuthAttempt()
      tracker.begin(origin, staleAttempt)
      checkEq(authTrackerBridge.startOAuth(origin, "Google"), true, "seq16 tracker start 3 replaces attempt")
      checkEq(requests.take().first, "/api/oauth/preflight", "seq16 tracker preflight 3")
      checkNotNull(openedAuth.poll(10, TimeUnit.SECONDS)) { "Missing openAuthorize 3" }
      checkEq(tracker.consumeCancelOrigin(currentAttempt = { authTrackerBridge.currentAuthAttempt() }), null, "seq16 newer attempt prevents stale cancel")

      authTrackerBridge.close()
      authTrackerBridge.join()
      server.close()
      serverThread.join()

      // The WebSocket client completes the RFC 6455 handshake, unmasks server frames, joins
      // fragments, answers pings, and reports the close or a stray continuation.
      for (orphan in listOf(false, true)) {
        val wsServer = ServerSocket(0, 1, java.net.InetAddress.getLoopbackAddress())
        val wsFrames = java.util.concurrent.LinkedBlockingQueue<String>()
        val wsThread = Thread {
          wsServer.accept().use { socket ->
            val input = java.io.DataInputStream(java.io.BufferedInputStream(socket.getInputStream()))
            MiniWebSocket.readLine(input)
            var key = ""
            while (true) {
              val line = MiniWebSocket.readLine(input)
              if (line.isEmpty()) break
              if (line.startsWith("Sec-WebSocket-Key:")) key = line.substringAfter(':').trim()
            }
            val out = socket.getOutputStream()
            out.write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${MiniWebSocket.acceptFor(key)}\r\n\r\n".toByteArray())
            out.write(byteArrayOf(0x01, 0x03) + "40{".toByteArray())
            out.write(byteArrayOf(0x80.toByte(), 0x01) + "}".toByteArray())
            out.write(byteArrayOf(0x89.toByte(), 0x01, 0x70))
            out.write(byteArrayOf(0x82.toByte(), 0x02, 0x00, 0x7F))
            out.flush()
            val pong = input.readUnsignedByte()
            val pongLen = input.readUnsignedByte() and 0x7F
            val mask = ByteArray(4).also(input::readFully)
            val payload = ByteArray(pongLen).also(input::readFully)
            wsFrames.put("pong=${pong and 0x0F} masked=${mask.size} payload=${(payload[0].toInt() xor mask[0].toInt()).toChar()}")
            val terminal = if (orphan) byteArrayOf(0x80.toByte(), 0x00)
              else byteArrayOf(0x88.toByte(), 0x02, 0x03, 0xE8.toByte())
            out.write(terminal)
            out.flush()
          }
        }.apply { isDaemon = true; start() }
        val socketEvents = java.util.concurrent.LinkedBlockingQueue<String>()
        MiniWebSocket(
          java.net.URI("ws://127.0.0.1:${wsServer.localPort}/socket.io/?EIO=4&transport=websocket"),
          listOf("authorization" to "Bearer token"),
          object : MiniWebSocket.Listener {
            override fun onOpen() { socketEvents.put("open") }
            override fun onText(text: String) { socketEvents.put("text:$text") }
            override fun onBinary(bytes: ByteArray) { socketEvents.put("binary:${bytes.joinToString(",")}") }
            override fun onClosed(reason: String) { socketEvents.put("closed:$reason") }
          },
        ).run()
        wsThread.join()
        wsServer.close()
        val closed = if (orphan) "unexpected WebSocket continuation" else "closed by server"
        checkEq(socketEvents.toList(), listOf("open", "text:40{}", "binary:0,127", "closed:$closed"), "seq16 WebSocket frames")
        checkEq(wsFrames.take(), "pong=10 masked=4 payload=p", "seq16 WebSocket answers ping with a masked pong")
      }

      // The writer of a socket keeps the order of alternating text and binary frames. When the
      // server closes the socket, the bridge stops its writer, and the next socket writes in order.
      val expected = (0 until 40).map { i -> if (i % 2 == 0) "text:451-[$i]" else "binary:$i" }
      fun orderedRoundTrip(): Pair<List<String>, Boolean> {
        val orderServer = ServerSocket(0, 1, java.net.InetAddress.getLoopbackAddress())
        val received = java.util.concurrent.LinkedBlockingQueue<String>()
        val orderThread = Thread {
          orderServer.accept().use { socket ->
            val input = java.io.DataInputStream(java.io.BufferedInputStream(socket.getInputStream()))
            MiniWebSocket.readLine(input)
            var key = ""
            while (true) {
              val line = MiniWebSocket.readLine(input)
              if (line.isEmpty()) break
              if (line.startsWith("Sec-WebSocket-Key:")) key = line.substringAfter(':').trim()
            }
            socket.getOutputStream().apply {
              write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${MiniWebSocket.acceptFor(key)}\r\n\r\n".toByteArray())
              flush()
            }
            repeat(40) {
              val opcode = input.readUnsignedByte() and 0x0F
              val length = input.readUnsignedByte() and 0x7F
              val mask = ByteArray(4).also(input::readFully)
              val payload = ByteArray(length).also(input::readFully)
              for (i in payload.indices) payload[i] = (payload[i].toInt() xor mask[i % 4].toInt()).toByte()
              received.put(if (opcode == 1) "text:${String(payload)}" else "binary:${payload[0]}")
            }
          }
        }.apply { isDaemon = true; start() }
        val orderOpened = CountDownLatch(1)
        lateinit var ordered: OrderedSocket
        val orderClient = MiniWebSocket(
          java.net.URI("ws://127.0.0.1:${orderServer.localPort}/socket.io/?EIO=4&transport=websocket"),
          emptyList(),
          object : MiniWebSocket.Listener {
            override fun onOpen() { orderOpened.countDown() }
            override fun onText(text: String) {}
            override fun onBinary(bytes: ByteArray) {}
            override fun onClosed(reason: String) { ordered.shutdown() }
          },
        )
        ordered = OrderedSocket(orderClient)
        val orderReader = Thread(orderClient::run).apply { isDaemon = true; start() }
        orderOpened.await()
        for (i in 0 until 40) {
          if (i % 2 == 0) ordered.sendText("451-[$i]") else ordered.sendBinary(byteArrayOf(i.toByte()))
        }
        // The server closes the socket after the last frame; the reader then reports the close.
        orderThread.join()
        orderReader.join()
        orderServer.close()
        return received.toList() to ordered.isShutdown
      }
      for (round in 1..2) {
        val (frames, stopped) = orderedRoundTrip()
        checkEq(frames, expected, "seq16 OrderedSocket keeps the frame order of socket $round")
        checkEq(stopped, true, "seq16 the server close of socket $round stops its writer")
      }
    } finally {
      server.close()
      cloudDir.deleteRecursively()
    }
  } finally {
    NativeBridge.nativeDestroyHost(s2Handle)
    tmpDir.deleteRecursively()
  }

  // 17. End-to-end Text <-> SelectionCoordinator/InputConnection: pure-Rust fallback layout
  //     (proportional widths & per-paragraph UAX #9 BiDi), grab-offset 0px drag, vertical drag
  //     beyond 0.5*line_height, slow drag across length==0 coincidence point (10->8->6->5->3),
  //     required HostClipboard Copy/Cut/Paste, InputConnection.performContextMenuAction(cut/paste),
  //     zero-alloc fillOverlayGeometry, and ACTION_CANCEL.
  val selHandle = NativeBridge.nativeCreateHost()
  try {
    var overlayInvalidations = 0
    val ime = AffineImeController({ selHandle }, onMutated = { overlayInvalidations += 1 })
    val sel = AndroidSelectionCoordinator({ selHandle }, onMutated = { overlayInvalidations += 1 })
    sel.setViewport(1080f, 2400f, 3f)

    // Proportional fallback widths: "WWWW" is strictly wider than "iiii".
    checkEq(ime.commitText("iiii", 1), true, "seq17 commit iiii")
    checkEq(ime.setSelection(0, 4), true, "seq17 select iiii")
    val narrowWidth = sel.overlayGeometry()!![9] - sel.overlayGeometry()!![3]
    checkEq(ime.replaceText(0, ime.readText().length, "WWWW", 1), true, "seq17 replace with WWWW")
    checkEq(ime.setSelection(0, 4), true, "seq17 select WWWW")
    val wideWidth = sel.overlayGeometry()!![9] - sel.overlayGeometry()!![3]
    checkEq(wideWidth > narrowWidth * 1.5f, true, "seq17 proportional fallback WWWW wider than iiii")

    // Insert "Hello world" and select [6, 11) ("world") -> handles & action menu auto-appear.
    val invBefore = overlayInvalidations
    checkEq(ime.replaceText(0, ime.readText().length, "Hello world", 1), true, "seq17 commit Hello world")
    checkEq(ime.setSelection(6, 11), true, "seq17 select [6, 11)")
    checkEq(overlayInvalidations > invBefore, true, "seq17 IME mutations trigger overlay invalidation")
    checkEq(ime.getSelectedText(), "world", "seq17 initial selected text")
    val g0 = sel.overlayGeometry()!!
    checkEq(g0.size, 24, "seq17 fixed 24-float overlay geometry")
    checkEq(g0[0], 1f, "seq17 has_selection=1")
    checkEq(g0[1], 0f, "seq17 LTR direction=0")
    checkEq(g0[19], 1f, "seq17 action menu visible before drag")

    // Grab End handle center and apply authoritative endpoints -> tip & selection stay identical.
    val endCx = g0[11]
    val endCy = g0[12]
    val endTipX = g0[9]
    val startTipX = g0[3]
    val startTipY = g0[4]
    val endTipY = g0[10]
    checkEq(sel.beginDrag(endCx, endCy), 2, "seq17 hit End handle")
    sel.applyTextDragEndpoints(startTipX, startTipY, endTipX, endTipY, 60f, false, 2)
    checkEq(ime.getSelectedText(), "world", "seq17 0px drag preserves selection")
    val gDragBuf = FloatArray(24)
    checkEq(sel.fillOverlayGeometry(gDragBuf), true, "seq17 zero-alloc fillOverlayGeometry succeeds")
    checkEq(gDragBuf[14], 1f, "seq17 magnifier visible during drag")
    checkEq(gDragBuf[19], 0f, "seq17 action menu hidden during drag")
    // Magnifier anchor_y must sit at the line vertical midpoint (strictly above tip_y).
    checkEq(gDragBuf[16] < gDragBuf[10], true, "seq17 magnifier focus_y centered on line midpoint")

    // Vertical drag beyond 0.5*line_height on a single line keeps End active and magnifier at right end.
    for (dy in listOf(-43f, -60f, -120f, 0f, 43f, 120f, 0f)) {
      sel.applyTextDragEndpoints(startTipX, startTipY, endTipX, endTipY, 60f, false, 2)
      checkEq(ime.selectionStart(), 6, "seq17 vertical drag dy=$dy keeps start=6")
      checkEq(ime.selectionEnd(), 11, "seq17 vertical drag dy=$dy keeps end=11")
      checkEq(sel.fillOverlayGeometry(gDragBuf), true, "seq17 fillOverlayGeometry at dy=$dy")
      checkEq(
        kotlin.math.abs(gDragBuf[15] - endTipX) < 0.01f,
        true,
        "seq17 magnifier anchor_x stays on right end at dy=$dy",
      )
    }

    // Continuous drag across coincidence point (length==0) -> inverted selection [3, 6) == "lo ".
    checkEq(ime.setSelection(3, 6), true, "seq17 inverted selection [3, 6)")
    sel.applyTextDragEndpoints(startTipX - 80f, startTipY, startTipX, startTipY, 60f, false, 1)
    checkEq(ime.selectionStart(), 3, "seq17 inverted selection start=3")
    checkEq(ime.selectionEnd(), 6, "seq17 inverted selection end=6")
    checkEq(ime.getSelectedText(), "lo ", "seq17 inverted selection text == 'lo '")
    checkEq(sel.endDrag(), true, "seq17 endDrag restores action menu")

    // Real HostClipboard integration: pre-seeded stale value replaced on Copy & Cut,
    // failing clipboard aborts Cut before deleting text, Paste restores Cut text.
    var clipboardStore: String? = "stale-clipboard"
    val mockClipboard = object : HostClipboard {
      override fun setPlainText(label: String, text: String): Boolean {
        clipboardStore = text
        return true
      }
      override fun getPlainText(): String? = clipboardStore
    }
    val failingClipboard = object : HostClipboard {
      override fun setPlainText(label: String, text: String): Boolean = false
      override fun getPlainText(): String? = null
    }
    checkEq(sel.performCopy(ime, mockClipboard), "lo ", "seq17 Copy returns 'lo '")
    checkEq(clipboardStore, "lo ", "seq17 Copy wrote 'lo ' to HostClipboard")

    // ACTION_CANCEL hides magnifier cleanly.
    val gBeforeCancel = sel.overlayGeometry()!!
    checkEq(sel.beginDrag(gBeforeCancel[5], gBeforeCancel[6]) != 0, true, "seq17 begin drag before cancel")
    checkEq(sel.overlayGeometry()!![14], 1f, "seq17 magnifier shown before cancel")
    sel.cancelDrag()
    checkEq(sel.overlayGeometry()!![14], 0f, "seq17 ACTION_CANCEL hides magnifier")

    // Cut with failing clipboard must NOT delete text; Cut with working clipboard writes BEFORE deleting.
    checkEq(sel.performCut(ime, failingClipboard), null, "seq17 Cut aborts when clipboard write fails")
    checkEq(ime.readText(), "Hello world", "seq17 text preserved when clipboard write fails")
    clipboardStore = "stale-before-cut"

    // Real InputConnection.performContextMenuAction(cut / paste / selectAll) round-trip.
    val ctxIc = AffineSurfaceView.createInputConnection(
      handleProvider = { selHandle },
      onContextMenuAction = { actionId ->
        sel.handleContextMenuAction(actionId, ime, mockClipboard)
      },
    )
    checkEq(ctxIc.performContextMenuAction(android.R.id.cut), true, "seq17 IC performContextMenuAction(cut)")
    checkEq(clipboardStore, "lo ", "seq17 IC cut wrote 'lo ' to HostClipboard")
    checkEq(ime.readText(), "Helworld", "seq17 text after IC cut")
    checkEq(sel.overlayGeometry()!![0], 0f, "seq17 collapsed selection auto-hides handles")
    checkEq(ctxIc.performContextMenuAction(android.R.id.paste), true, "seq17 IC performContextMenuAction(paste)")
    checkEq(ime.readText(), "Hello world", "seq17 IC paste restored exact original text")
    checkEq(ime.selectionStart(), 6, "seq17 IC paste placed cursor at end of pasted span")
    checkEq(ime.selectionEnd(), 6, "seq17 IC paste collapsed selection")
    checkEq(ctxIc.performContextMenuAction(android.R.id.selectAll), true, "seq17 IC selectAll")
    checkEq(ime.getSelectedText(), "Hello world", "seq17 IC selectAll selected full text")

    // Per-paragraph ("\n") UAX #9 BiDi: paragraph 0 ("A") is LTR, paragraph 1 ("שלום") is RTL.
    checkEq(ime.replaceText(0, ime.readText().length, "A\nשלום", 1), true, "seq17 insert mixed BiDi paragraphs")
    checkEq(ime.setSelection(0, 1), true, "seq17 select LTR paragraph 0")
    checkEq(sel.overlayGeometry()!![1], 0f, "seq17 paragraph 0 ('A') is LTR")
    checkEq(ime.setSelection(2, 6), true, "seq17 select RTL paragraph 1")
    val gParaRtl = sel.overlayGeometry()!!
    checkEq(gParaRtl[1], 1f, "seq17 paragraph 1 ('שלום') is RTL")
    checkEq(gParaRtl[3] > gParaRtl[9], true, "seq17 paragraph 1 Start tip visually right of End tip")

    // Pure RTL ("שלום עולם"): direction=1, Start handle visually right of End handle, drag updates IME.
    checkEq(ime.replaceText(0, ime.readText().length, "שלום עולם", 1), true, "seq17 insert RTL text")
    checkEq(ime.setSelection(0, 4), true, "seq17 select RTL [0, 4)")
    val gRtl = sel.overlayGeometry()!!
    checkEq(gRtl[1], 1f, "seq17 RTL direction=1")
    checkEq(gRtl[3] > gRtl[9], true, "seq17 RTL Start tip is visually right of End tip")
    checkEq(sel.beginDrag(gRtl[11], gRtl[12]), 2, "seq17 hit RTL End handle")
    checkEq(ime.setSelection(0, 6), true, "seq17 RTL selection [0, 6)")
    sel.applyTextDragEndpoints(gRtl[3], gRtl[4], gRtl[9] - 56.88f, gRtl[10], 60f, true, 2)
    checkEq(ime.selectionStart(), 0, "seq17 RTL selection start=0")
    checkEq(ime.selectionEnd(), 6, "seq17 RTL selection end=6")
    checkEq(sel.endDrag(), true, "seq17 RTL endDrag")
    sel.clear()
    checkEq(sel.overlayGeometry()!![0], 0f, "seq17 clear hides selection")
  } finally {
    NativeBridge.nativeDestroyHost(selHandle)
  }

  // 18. Surface recreation state preservation (DPI, scroll, IME text, texture generation),
  //     nav-bar-deducted effective IME inset, cross-generation readiness guard, and Vulkan -> GLES3 recovery.
  val recHandle = NativeBridge.nativeCreateHost()
  try {
    val ime = AffineImeController { recHandle }
    checkEq(ime.commitText("persist-me", 1), true, "seq18 seed IME text")
    NativeBridge.nativeOnSurfaceInsetsPx(recHandle, 120, 0, 72, 0, 900, 3.0f)
    checkEq(NativeBridge.nativeGetSurfaceDensity(recHandle), 3.0f, "seq18 density preserved")
    checkEq(NativeBridge.nativeGetEffectiveImeBottomDp(recHandle), 276.0f, "seq18 IME inset deducts nav bar bottom")
    NativeBridge.nativeSetSurfaceScrollOffset(recHandle, 0f, 512.5f)

    // Select Vulkan (1), report Vulkan device loss -> downgrades seamlessly to GLES3 (2).
    checkEq(NativeBridge.nativeSelectRenderBackend(recHandle, true, true), 1, "seq18 selected Vulkan")
    checkEq(NativeBridge.nativeReportVulkanDeviceLost(recHandle), 2, "seq18 Vulkan device loss downgrades to GLES3")
    checkEq(NativeBridge.nativeGetRenderBackend(recHandle), 2, "seq18 active backend is GLES3")
    checkEq(NativeBridge.nativeGetTextureGeneration(recHandle) >= 1L, true, "seq18 texture generation advanced")

    // Background destroy & rotation size change preserve scroll, density, and IME text;
    // before surfaceCreated + surfaceChanged pair completes, surface stays not ready.
    NativeBridge.nativeOnSurfaceChanged(recHandle, 1, 1080, 2400)
    NativeBridge.nativeOnSurfaceDestroyed(recHandle)
    checkEq(NativeBridge.nativeIsSurfaceReady(recHandle), false, "seq18 destroyed surface not ready")
    checkEq(NativeBridge.nativeOnFrameTick(recHandle, 20_000_000L), 0, "seq18 detached tick returns 0")
    NativeBridge.nativeOnSurfaceChanged(recHandle, 1, 2400, 1080)
    checkEq(NativeBridge.nativeHasPendingFrame(recHandle), true, "seq18 pending frame set after destroy")
    checkEq(NativeBridge.nativeGetSurfaceScrollY(recHandle), 512.5f, "seq18 scroll offset preserved")
    checkEq(NativeBridge.nativeGetSurfaceDensity(recHandle), 3.0f, "seq18 density preserved after destroy")
    checkEq(ime.readText(), "persist-me", "seq18 IME text preserved across surface destroy")
  } finally {
    NativeBridge.nativeDestroyHost(recHandle)
  }

  // 19. API 26+ AutofillManager virtual view structure bridge vs API 24/25 silent degradation,
  //     zero fake placeholders, IME write-back, and sensitive value wipe on commit/cancel.
  for (legacySdk in listOf(24, 25)) {
    val legacyAfHandle = NativeBridge.nativeCreateHost()
    try {
      val events = mutableListOf<String>()
      val mockBackend = object : AutofillPlatformBackend {
        override fun notifyViewEntered(autofillId: Int, left: Int, top: Int, right: Int, bottom: Int) {
          events.add("enter:$autofillId")
        }
        override fun notifyViewExited(autofillId: Int) { events.add("exit:$autofillId") }
        override fun notifyValueChanged(autofillId: Int, text: String) { events.add("val:$autofillId") }
        override fun commit() { events.add("commit") }
        override fun cancel() { events.add("cancel") }
      }
      val af = AndroidAutofillController(legacySdk, { legacyAfHandle }, mockBackend)
      checkEq(af.isEnabled, false, "seq19 API $legacySdk autofill disabled")
      checkEq(af.registerField(101, 1, 10, 20, 400, 80, false, 0), false, "seq19 API $legacySdk register blocked")
      af.onFieldFocusChanged(101)
      checkEq(af.onAutofillValues(mapOf(101 to "a@b.com")), 0, "seq19 API $legacySdk autofill ignored")
      checkEq(af.commit(), false, "seq19 API $legacySdk commit blocked")
      checkEq(events.isEmpty(), true, "seq19 API $legacySdk zero platform AutofillManager calls")
      checkEq(af.virtualNodesSnapshot().isEmpty(), true, "seq19 API $legacySdk empty virtual nodes")
    } finally {
      NativeBridge.nativeDestroyHost(legacyAfHandle)
    }
  }
  val api26Handle = NativeBridge.nativeCreateHost()
  try {
    val events = mutableListOf<String>()
    val mockBackend = object : AutofillPlatformBackend {
      override fun notifyViewEntered(autofillId: Int, left: Int, top: Int, right: Int, bottom: Int) {
        events.add("enter:$autofillId:$left,$top,$right,$bottom")
      }
      override fun notifyViewExited(autofillId: Int) { events.add("exit:$autofillId") }
      override fun notifyValueChanged(autofillId: Int, text: String) { events.add("val:$autofillId:$text") }
      override fun commit() { events.add("commit") }
      override fun cancel() { events.add("cancel") }
    }
    var syncingFocus = false
    lateinit var af: AndroidAutofillController
    val ime = AffineImeController(
      handleProvider = { api26Handle },
      onMutated = {},
      onTextEdited = { edited ->
        if (!syncingFocus) {
          af.onFocusedTextEdited(edited)
        }
      },
    )
    val afIc = AffineSurfaceView.createInputConnection(
      handleProvider = { api26Handle },
      onMutated = {},
      onTextEdited = { edited ->
        if (!syncingFocus) {
          af.onFocusedTextEdited(edited)
        }
      },
    )
    af = AndroidAutofillController(
      sdkInt = 26,
      handleProvider = { api26Handle },
      backend = mockBackend,
      onValueCommitted = { id, text ->
        if (af.focusedFieldId() == id) {
          syncingFocus = true
          try {
            ime.replaceText(0, ime.readText().length, text, 1)
          } finally {
            syncingFocus = false
          }
        }
      },
      onFocusedFieldTextSync = { _, text ->
        syncingFocus = true
        try {
          ime.replaceText(0, ime.readText().length, text, 1)
        } finally {
          syncingFocus = false
        }
      },
    )
    checkEq(af.isEnabled, true, "seq19 API 26 autofill enabled")
    checkEq(af.registerField(101, 1, 20, 100, 800, 180, false, 0), true, "seq19 register email field")
    checkEq(af.registerField(102, 2, 20, 200, 800, 280, true, 8), true, "seq19 register password field")
    checkEq(af.registerField(103, 3, 20, 300, 800, 380, false, 0), true, "seq19 register OTP field")
    // Empty/unset fields MUST return null (never synthetic "********" or spaces).
    checkEq(af.resolveVirtualFieldValueForStructure(102), null, "seq19 unset password emits null, never fake asterisks")
    checkEq(af.virtualNodesSnapshot().size, 3, "seq19 3 virtual autofill nodes exposed")

    // Pure manual typing without any prior Autofill write-back:
    // focus email (101) -> type "a@b.c" -> switch to password (102) -> switch back to email (101) => "a@b.c" preserved.
    af.onFieldFocusChanged(101)
    checkEq(afIc.commitText("a@b.c", 1), true, "seq19 manual type a@b.c without prior autofill")
    checkEq(af.readFormValues()["email"], "a@b.c", "seq19 manual typed email stored in autofill state")
    af.onFieldFocusChanged(102)
    checkEq(ime.readText(), "", "seq19 switching to empty password clears IME")
    af.onFieldFocusChanged(101)
    checkEq(ime.readText(), "a@b.c", "seq19 returning to email restores manually typed a@b.c")
    checkEq(af.readFormValues()["email"], "a@b.c", "seq19 form email remains a@b.c")

    // Matrix test: 2 focus targets (email vs password) x 2 batch orders ([email, password] vs [password, email]).
    // IME must ALWAYS equal the currently focused field and NEVER be overwritten by another field's password.
    val batchOrders = listOf(
      "email_first" to linkedMapOf(101 to "darksky@affine.pro", 102 to "hunter2!"),
      "password_first" to linkedMapOf(102 to "hunter2!", 101 to "darksky@affine.pro"),
    )
    for ((focusId, expectedIme) in listOf(101 to "darksky@affine.pro", 102 to "hunter2!")) {
      for ((orderName, batch) in batchOrders) {
        af.onFieldFocusChanged(focusId)
        checkEq(
          AffineSurfaceView.dispatchAutofillBatch(af, batch),
          2,
          "seq19 batch $orderName focus=$focusId applied 2 fields",
        )
        checkEq(
          ime.readText(),
          expectedIme,
          "seq19 batch $orderName focus=$focusId keeps IME strictly isolated to focused field",
        )
        val form = af.readFormValues()
        checkEq(form["email"], "darksky@affine.pro", "seq19 form email preserved ($orderName)")
        checkEq(form["password"], "hunter2!", "seq19 form password preserved ($orderName)")
      }
    }

    // Manual IME edit round-trip: focus email (101) -> autofill A -> manual InputConnection edit to B ->
    // switch focus to password (102) -> switch back to email (101) => both IME and form read B (never A).
    af.onFieldFocusChanged(101)
    checkEq(ime.readText(), "darksky@affine.pro", "seq19 email focused starts with autofilled A")
    checkEq(afIc.deleteSurroundingText(18, 0), true, "seq19 manual deleteSurroundingText on email")
    checkEq(afIc.commitText("edited@affine.pro", 1), true, "seq19 manual commitText B on email")
    checkEq(ime.readText(), "edited@affine.pro", "seq19 IME now has manual edit B")
    checkEq(af.readFormValues()["email"], "edited@affine.pro", "seq19 autofill store synced manual edit B")
    af.onFieldFocusChanged(102)
    checkEq(ime.readText(), "hunter2!", "seq19 switching to password loads password")
    af.onFieldFocusChanged(101)
    checkEq(ime.readText(), "edited@affine.pro", "seq19 returning to email preserves manual edit B (never clobbered by A)")
    checkEq(af.readFormValues()["email"], "edited@affine.pro", "seq19 form email remains B after round-trip")

    // Clearing field text to "" must still notify AutofillManager.
    checkEq(af.updateFieldText(102, ""), true, "seq19 clear password text")
    checkEq(events.contains("val:102:"), true, "seq19 empty text still notifies notifyValueChanged")
    checkEq(af.resolveVirtualFieldValueForStructure(102), null, "seq19 cleared password resolves to null")

    // Re-fill and verify structure JSON never leaks plaintext, then commit/cancel/clear wipe memory.
    checkEq(af.updateFieldText(102, "hunter2!"), true, "seq19 restore password")
    val structJson = af.virtualStructureJson()
    checkEq(structJson.contains("\"emailAddress\""), true, "seq19 structure includes emailAddress")
    checkEq(structJson.contains("\"password\""), true, "seq19 structure includes password")
    checkEq(structJson.contains("\"smsOTPCode\""), true, "seq19 structure includes smsOTPCode")
    checkEq(structJson.contains("hunter2!"), false, "seq19 structure JSON never leaks plaintext password")
    checkEq(af.commit(), true, "seq19 autofill commit succeeded")
    checkEq(af.resolveVirtualFieldValueForStructure(102), null, "seq19 commit wiped cached password")
    checkEq(af.updateFieldText(102, "temp-secret"), true, "seq19 updateFieldText updates password")
    checkEq(af.cancel(), true, "seq19 cancel wipes cached password")
    checkEq(af.resolveVirtualFieldValueForStructure(102), null, "seq19 password wiped after cancel")
    af.clearFields()
    checkEq(af.virtualNodesSnapshot().isEmpty(), true, "seq19 clearFields removes all virtual nodes")
    checkEq(events.contains("enter:101:20,100,800,180"), true, "seq19 notified enter 101")
    checkEq(events.contains("exit:101"), true, "seq19 notified exit 101")
    checkEq(events.contains("enter:102:20,200,800,280"), true, "seq19 notified enter 102")
    checkEq(events.contains("commit"), true, "seq19 notified commit")
    checkEq(events.contains("cancel"), true, "seq19 notified cancel")
  } finally {
    NativeBridge.nativeDestroyHost(api26Handle)
  }

  // 20. Four-phase predictive back dispatcher across API levels (24, 33, 34) with real
  //     decrementing back_stack_depth, standalone API 34+ button-back, and re-entrancy guard.
  val backCases = listOf(
    Triple(24, 0, false),
    Triple(32, 0, false),
    Triple(33, 1, false),
    Triple(34, 2, true),
    Triple(35, 2, true),
  )
  for ((sdk, expectedMode, supportsPredictive) in backCases) {
    val backHandle = NativeBridge.nativeCreateHost()
    try {
      var exitCalls = 0
      var reentrantBlocked = false
      var probeReentrantOnNextMutate = false
      val visitedDestinations = mutableListOf<String>()
      val docStore = HostDocumentStore()
      var switchingDoc = false
      val navIme = AffineImeController(
        handleProvider = { backHandle },
        onMutated = {},
        onTextEdited = { text ->
          if (!switchingDoc) {
            docStore.saveCurrent(text)
          }
        },
      )
      lateinit var dispatcher: AndroidBackDispatcher
      dispatcher = AndroidBackDispatcher(
        sdkInt = sdk,
        handleProvider = { backHandle },
        onMutated = {
          // Verify re-entrant commit inside Commit callback is blocked without double-popping.
          if (probeReentrantOnNextMutate) {
            probeReentrantOnNextMutate = false
            if (supportsPredictive) {
              if (!dispatcher.onBackInvoked()) reentrantBlocked = true
            } else {
              if (!dispatcher.onLegacyBackPressed()) reentrantBlocked = true
            }
          }
        },
        onDestinationChanged = { dest ->
          if (dest != null) {
            visitedDestinations.add(dest)
            if (docStore.activeDocumentId != dest) {
              val targetText = docStore.switchTo(dest, navIme.currentText())
              switchingDoc = true
              try {
                navIme.replaceText(0, navIme.currentText().length, targetText, 1)
              } finally {
                switchingDoc = false
              }
            }
          }
        },
        onSystemExit = { exitCalls += 1 },
      )
      checkEq(dispatcher.dispatchMode, expectedMode, "seq20 API $sdk dispatchMode")
      checkEq(dispatcher.currentDestination(), "workspace/home", "seq20 API $sdk starts on root destination")

      if (supportsPredictive) {
        // Case A: 3-page real destination stack ("workspace/home" -> "doc/welcome" -> "doc/settings")
        // driven via real host navigation entrypoints (navigateTo / openDocument),
        // with two consecutive standalone button/key onBackInvoked() WITHOUT onBackStarted().
        checkEq(dispatcher.navigateTo("doc/welcome"), true, "seq20 API $sdk navigateTo doc/welcome")
        checkEq(dispatcher.openDocument("settings"), true, "seq20 API $sdk openDocument settings")
        checkEq(dispatcher.currentDestination(), "doc/settings", "seq20 API $sdk active route doc/settings")
        probeReentrantOnNextMutate = true
        checkEq(dispatcher.onBackInvoked(), true, "seq20 API $sdk standalone back #1 pops to doc/welcome")
        checkEq(dispatcher.currentDestination(), "doc/welcome", "seq20 API $sdk route now doc/welcome")
        checkEq(reentrantBlocked, true, "seq20 API $sdk re-entrant onBackInvoked blocked")
        checkEq(dispatcher.onBackInvoked(), true, "seq20 API $sdk standalone back #2 pops to workspace/home")
        checkEq(dispatcher.currentDestination(), "workspace/home", "seq20 API $sdk route now workspace/home")
        checkEq(exitCalls, 0, "seq20 API $sdk no exit while popping stack")
        checkEq(dispatcher.onBackInvoked(), false, "seq20 API $sdk standalone back #3 at root returns false")
        checkEq(exitCalls, 1, "seq20 API $sdk root delegates to onSystemExit")

        // Case B: Real document content switch (Doc A -> Doc B):
        // Gesture Cancel keeps "Doc B"; Gesture Commit restores "Doc A";
        // follow-up standalone button back pops to workspace/home; root exits.
        checkEq(dispatcher.openDocument("doc-a"), true, "seq20 API $sdk openDocument doc-a")
        checkEq(navIme.commitText("Doc A", 1), true, "seq20 API $sdk write Doc A")
        checkEq(dispatcher.openDocument("doc-b"), true, "seq20 API $sdk openDocument doc-b")
        checkEq(navIme.commitText("Doc B", 1), true, "seq20 API $sdk write Doc B")
        checkEq(docStore.activeDocumentId, "doc/doc-b", "seq20 API $sdk active doc is doc/doc-b")
        checkEq(navIme.currentText(), "Doc B", "seq20 API $sdk IME holds Doc B")
        checkEq(dispatcher.onBackStarted(0f), true, "seq20 API $sdk gesture Start")
        checkEq(dispatcher.onBackProgressed(0.5f), true, "seq20 API $sdk gesture Progress")
        checkEq(dispatcher.onBackCancelled(), true, "seq20 API $sdk gesture Cancel")
        checkEq(dispatcher.currentDestination(), "doc/doc-b", "seq20 API $sdk Cancel keeps doc/doc-b")
        checkEq(navIme.currentText(), "Doc B", "seq20 API $sdk Cancel keeps Doc B content")
        checkEq(dispatcher.onBackStarted(0f), true, "seq20 API $sdk second gesture Start")
        checkEq(dispatcher.onBackProgressed(0.8f), true, "seq20 API $sdk second gesture Progress")
        checkEq(dispatcher.onBackInvoked(), true, "seq20 API $sdk gesture Commit pops to doc/doc-a")
        checkEq(dispatcher.currentDestination(), "doc/doc-a", "seq20 API $sdk route doc/doc-a after gesture")
        checkEq(docStore.activeDocumentId, "doc/doc-a", "seq20 API $sdk activeDocumentId restored to doc/doc-a")
        checkEq(navIme.currentText(), "Doc A", "seq20 API $sdk IME content restored to Doc A")
        checkEq(dispatcher.onBackInvoked(), true, "seq20 API $sdk follow-up button back pops to workspace/home")
        checkEq(dispatcher.currentDestination(), "workspace/home", "seq20 API $sdk route workspace/home after button")
        checkEq(dispatcher.onBackInvoked(), false, "seq20 API $sdk root back returns false")
        checkEq(exitCalls, 2, "seq20 API $sdk second root exit delegated")
        checkEq(visitedDestinations.contains("doc/doc-a"), true, "seq20 API $sdk destination callback fired")
      } else {
        checkEq(dispatcher.navigateTo("doc/welcome"), true, "seq20 API $sdk navigateTo doc/welcome")
        checkEq(dispatcher.openDocument("settings"), true, "seq20 API $sdk openDocument settings")
        checkEq(dispatcher.onBackStarted(0f), false, "seq20 API $sdk predictive Start disabled")
        probeReentrantOnNextMutate = true
        checkEq(dispatcher.onLegacyBackPressed(), true, "seq20 API $sdk legacy #1 pops to doc/welcome")
        checkEq(dispatcher.currentDestination(), "doc/welcome", "seq20 API $sdk legacy route doc/welcome")
        checkEq(reentrantBlocked, true, "seq20 API $sdk re-entrant onLegacyBackPressed blocked")
        checkEq(dispatcher.onLegacyBackPressed(), true, "seq20 API $sdk legacy #2 pops to workspace/home")
        checkEq(dispatcher.currentDestination(), "workspace/home", "seq20 API $sdk legacy route workspace/home")
        checkEq(exitCalls, 0, "seq20 API $sdk no exit while popping stack")
        checkEq(dispatcher.onLegacyBackPressed(), false, "seq20 API $sdk legacy root returns false")
        checkEq(exitCalls, 1, "seq20 API $sdk legacy root delegates to system exit")
      }
    } finally {
      NativeBridge.nativeDestroyHost(backHandle)
    }
  }

  // 21. Native PdfRenderer page bridge: valid ARGB_8888 -> RGBA8, negative dpiBucket clamp,
  //     out-of-bounds & OOM cap rejection, and >4096-pixel multi-chunk streaming conversion.
  var backendRenderCalls = 0
  val fakePdfBackend = object : PdfPageBackend {
    override fun pageCount(): Int = 3
    override fun renderPageArgb(pageIndex: Int, widthPx: Int, heightPx: Int): IntArray {
      backendRenderCalls += 1
      if (widthPx == 2 && heightPx == 2) {
        return intArrayOf(
          0xFF112233.toInt(),
          0x80AABBCC.toInt(),
          0xFFFFFFFF.toInt(),
          0x00010203,
        )
      }
      return IntArray(widthPx * heightPx) { idx ->
        if (idx % 2 == 0) 0xFF102030.toInt() else 0x80405060.toInt()
      }
    }
    override fun close() {}
  }
  AndroidPdfPageRenderer("doc-pdf-1", fakePdfBackend).use { pdf ->
    checkEq(pdf.renderPageRgba(-1, 2, 2), null, "seq21 negative page rejected")
    checkEq(pdf.renderPageRgba(3, 2, 2), null, "seq21 out-of-bounds page rejected")
    checkEq(pdf.renderPageRgba(0, 4097, 2), null, "seq21 OOM width > 4096 rejected")
    checkEq(pdf.renderPageRgba(0, 0, 2), null, "seq21 zero width rejected")
    checkEq(backendRenderCalls, 0, "seq21 invalid requests never invoke PdfRenderer backend")

    val page = pdf.renderPageRgba(1, 2, 2, dpiBucket = 320)
    checkEq(page != null, true, "seq21 valid 2x2 page rendered")
    checkEq(backendRenderCalls, 1, "seq21 backend invoked once for valid page")
    checkEq(page!!.cacheKey, "pdf:doc-pdf-1:p1:2x2@320dpi", "seq21 deterministic cache key")
    val expectedRgba = byteArrayOf(
      0x11, 0x22, 0x33, 0xFF.toByte(),
      0xAA.toByte(), 0xBB.toByte(), 0xCC.toByte(), 0x80.toByte(),
      0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(),
      0x01, 0x02, 0x03, 0x00,
    )
    checkEq(page.rgbaBytes.contentEquals(expectedRgba), true, "seq21 exact ARGB_8888 -> RGBA8 conversion")

    // Negative dpiBucket clamps to 72dpi without NPE.
    checkEq(
      NativeBridge.nativePdfPageCacheKey("doc-pdf-1", 1, 2, 2, -100),
      "pdf:doc-pdf-1:p1:2x2@72dpi",
      "seq21 negative dpiBucket clamped to 72dpi without NPE",
    )
    // Mismatched array length rejected before conversion.
    checkEq(
      NativeBridge.nativePdfConvertArgbToRgba(intArrayOf(1, 2, 3), 2, 2),
      null,
      "seq21 mismatched pixel array length returns null",
    )
    // Multi-chunk streaming conversion (> 4096 pixels: 100 x 50 = 5000 pixels).
    val largePage = pdf.renderPageRgba(2, 100, 50, dpiBucket = -5)
    checkEq(largePage != null, true, "seq21 100x50 multi-chunk streaming page rendered")
    checkEq(largePage!!.cacheKey, "pdf:doc-pdf-1:p2:100x50@72dpi", "seq21 negative dpi clamped via renderer")
    checkEq(largePage.rgbaBytes.size, 5000 * 4, "seq21 5000-pixel RGBA8 byte length")
    checkEq(largePage.rgbaBytes[0], 0x10.toByte(), "seq21 chunk 0 pixel 0 R")
    checkEq(largePage.rgbaBytes[4999 * 4 + 3], 0x80.toByte(), "seq21 chunk 1 last pixel A")
  }

  // 22. Authoritative TextLayoutAuthority selection parity (zero snap-back to Rust estimates on
  //     ACTION_UP/ACTION_CANCEL/selectAll), line-midpoint vertical grab probe on multi-line text,
  //     cross-anchor active_drag flip for loupe tracking, and strict Autofill/Document buffer isolation.
  val layoutParityHandle = NativeBridge.nativeCreateHost()
  try {
    val narrowLayout = object : TextLayoutAuthority {
      override var cachedText: String = ""
      private val originX = 72f
      private val originY = 240f
      private val lineH = 60f

      private fun charWidth(c: Char): Float = when (c) {
        'i' -> 8f
        ' ' -> 14f
        else -> 30f
      }

      override fun ensureLayoutReady(text: String, viewportWidthPx: Int, density: Float): Boolean {
        cachedText = text
        return true
      }

      override fun caretBounds(
        utf16Offset: Int,
        isSelectionEnd: Boolean,
        selStart: Int,
        selEnd: Int,
      ): CaretBounds {
        val off = utf16Offset.coerceIn(0, cachedText.length)
        var line = 0
        var x = originX
        for (idx in 0 until off) {
          val ch = cachedText[idx]
          if (ch == '\n') {
            line += 1
            x = originX
          } else {
            x += charWidth(ch)
          }
        }
        val top = originY + line * lineH
        return CaretBounds(x = x, top = top, bottom = top + lineH, lineIndex = line, isRtlParagraph = false)
      }

      override fun selectionEndCarets(selStart: Int, selEnd: Int): Pair<CaretBounds, CaretBounds> =
        caretBounds(selStart, false, selStart, selEnd) to caretBounds(selEnd, true, selStart, selEnd)

      override fun closestOffset(x: Float, y: Float): Int {
        val lines = cachedText.split('\n')
        val targetLine = if (y < originY) 0 else ((y - originY) / lineH).toInt().coerceIn(0, lines.lastIndex)
        var lineStartOff = 0
        for (l in 0 until targetLine) {
          lineStartOff += lines[l].length + 1
        }
        val lineText = lines[targetLine]
        var bestOff = lineStartOff
        var curX = originX
        var bestDist = kotlin.math.abs(x - curX)
        for (i in lineText.indices) {
          curX += charWidth(lineText[i])
          val d = kotlin.math.abs(x - curX)
          if (d < bestDist) {
            bestDist = d
            bestOff = lineStartOff + i + 1
          }
        }
        return bestOff
      }
    }

    val ime = AffineImeController { layoutParityHandle }
    val sel = AndroidSelectionCoordinator({ layoutParityHandle })
    sel.setViewport(1080f, 2400f, 3f)
    val gesture = SelectionGestureController(
      coordinator = sel,
      layoutAuthority = narrowLayout,
      selectionStartProvider = { ime.selectionStart() },
      selectionEndProvider = { ime.selectionEnd() },
      onSelectionChanged = { lo, hi -> ime.setSelection(lo, hi) },
    )

    // Part A: "iiiiiiiiii world" [11, 16) -> ACTION_DOWN -> ACTION_MOVE -> ACTION_UP & ACTION_CANCEL
    // and performContextMenuAction(selectAll) must keep 0.0px error against TextLayoutAuthority.
    checkEq(ime.commitText("iiiiiiiiii world", 1), true, "seq22 commit narrow-i string")
    checkEq(ime.setSelection(11, 16), true, "seq22 select [11, 16) world")
    gesture.syncSelectionFromLayout(ime.currentText(), 11, 16, 1080, 3f)
    val expectedWorld = narrowLayout.selectionEndCarets(11, 16)
    val gInit = sel.overlayGeometry()!!
    checkEq(gInit[3], expectedWorld.first.x, "seq22 initial start tip matches authoritative layout")
    checkEq(gInit[9], expectedWorld.second.x, "seq22 initial end tip matches authoritative layout")
    checkEq(gesture.onDown(gInit[11], gInit[12], 3f), 2, "seq22 hit End handle on narrow-i string")
    checkEq(gesture.onMove(gInit[11], gInit[12]), true, "seq22 0px drag on narrow-i string")
    checkEq(gesture.onUp(1080, 3f), true, "seq22 ACTION_UP restores menu")
    val gAfterUp = sel.overlayGeometry()!!
    checkEq(gAfterUp[3], expectedWorld.first.x, "seq22 ACTION_UP start tip keeps 0px error (never snaps to Rust estimate)")
    checkEq(gAfterUp[9], expectedWorld.second.x, "seq22 ACTION_UP end tip keeps 0px error (never snaps to Rust estimate)")
    checkEq(gesture.onDown(gAfterUp[11], gAfterUp[12], 3f), 2, "seq22 hit End handle before cancel")
    checkEq(gesture.onCancel(1080, 3f), true, "seq22 ACTION_CANCEL finishes cleanly")
    val gAfterCancel = sel.overlayGeometry()!!
    checkEq(gAfterCancel[3], expectedWorld.first.x, "seq22 ACTION_CANCEL start tip keeps 0px error")
    checkEq(gAfterCancel[9], expectedWorld.second.x, "seq22 ACTION_CANCEL end tip keeps 0px error")

    val dummyClipboard = object : HostClipboard {
      var data: String? = null
      override fun setPlainText(label: String, text: String): Boolean { data = text; return true }
      override fun getPlainText(): String? = data
    }
    val selectAllIc = AffineSurfaceView.createInputConnection(
      handleProvider = { layoutParityHandle },
      onContextMenuAction = { id ->
        val ok = sel.handleContextMenuAction(id, ime, dummyClipboard)
        if (ok) gesture.syncSelectionFromLayout(ime.currentText(), ime.selectionStart(), ime.selectionEnd(), 1080, 3f)
        ok
      },
    )
    checkEq(selectAllIc.performContextMenuAction(android.R.id.selectAll), true, "seq22 IC selectAll")
    val expectedAll = narrowLayout.selectionEndCarets(0, 16)
    val gAll = sel.overlayGeometry()!!
    checkEq(gAll[3], expectedAll.first.x, "seq22 selectAll start tip matches layout")
    checkEq(gAll[9], expectedAll.second.x, "seq22 selectAll end tip matches layout")

    // Part B: Multi-line line-0 handle grab uses line midpoint (never jumps to line 1),
    // and cross-anchor inversion flips Rust active_drag so magnifier follows moving left end.
    checkEq(ime.replaceText(0, ime.currentText().length, "First line\nSecond line", 1), true, "seq22 seed 2-line text")
    checkEq(ime.setSelection(6, 10), true, "seq22 select line-0 'line' [6, 10)")
    gesture.syncSelectionFromLayout(ime.currentText(), 6, 10, 1080, 3f)
    val gMulti = sel.overlayGeometry()!!
    checkEq(gesture.onDown(gMulti[11], gMulti[12], 3f), 2, "seq22 grab line-0 End handle")
    // Stationary / tiny horizontal move must stay on line 0 (never jump to line 1).
    checkEq(gesture.onMove(gMulti[11], gMulti[12]), true, "seq22 stationary move on line 0")
    checkEq(ime.selectionStart(), 6, "seq22 line-0 grab stayed on line 0 start=6")
    checkEq(ime.selectionEnd(), 10, "seq22 line-0 grab stayed on line 0 end=10")
    // Drag right handle left past fixed anchor (offset 6) to offset 2 -> active_drag flips to Start
    // and magnifier.anchor_x tracks moving left end caret(2).x (NOT stationary right anchor caret(6).x).
    val targetLeftX = narrowLayout.caretBounds(2).x
    val endTipInitialX = narrowLayout.caretBounds(10).x
    checkEq(gesture.onMove(gMulti[11] + (targetLeftX - endTipInitialX), gMulti[12]), true, "seq22 cross-anchor drag to offset 2")
    checkEq(ime.selectionStart(), 2, "seq22 cross-anchor inverted start=2")
    checkEq(ime.selectionEnd(), 6, "seq22 cross-anchor inverted end=6")
    val gCross = sel.overlayGeometry()!!
    checkEq(gCross[14], 1f, "seq22 magnifier visible during cross-anchor drag")
    checkEq(kotlin.math.abs(gCross[15] - targetLeftX) < 0.01f, true, "seq22 magnifier anchor_x tracks moving left end")
    checkEq(gesture.onUp(1080, 3f), true, "seq22 release after cross-anchor drag")
    checkEq(ime.selectionStart(), 2, "seq22 post-release inverted start=2")
    checkEq(ime.selectionEnd(), 6, "seq22 post-release inverted end=6")

    // Mixed-BiDi outward teardrop orientation: embedded LTR run ("12", start_x < end_x) inside RTL
    // paragraph and embedded RTL run ("אב", start_x > end_x) inside LTR paragraph both lean outward.
    sel.updateSelection(200f, 300f, 240f, 300f, 60f, rtl = true, hasSelection = true)
    val gMixedLtrInRtl = sel.overlayGeometry()!!
    checkEq(gMixedLtrInRtl[5] < gMixedLtrInRtl[3], true, "seq22 RTL-para LTR-run start bulb leans left")
    checkEq(gMixedLtrInRtl[11] > gMixedLtrInRtl[9], true, "seq22 RTL-para LTR-run end bulb leans right")
    checkEq(gMixedLtrInRtl[11] - gMixedLtrInRtl[5] > gMixedLtrInRtl[7] * 2f, true, "seq22 RTL-para LTR-run bulbs never overlap")

    sel.updateSelection(240f, 300f, 200f, 300f, 60f, rtl = false, hasSelection = true)
    val gMixedRtlInLtr = sel.overlayGeometry()!!
    checkEq(gMixedRtlInLtr[5] > gMixedRtlInLtr[3], true, "seq22 LTR-para RTL-run start bulb leans right")
    checkEq(gMixedRtlInLtr[11] < gMixedRtlInLtr[9], true, "seq22 LTR-para RTL-run end bulb leans left")
    checkEq(gMixedRtlInLtr[5] - gMixedRtlInLtr[11] > gMixedRtlInLtr[7] * 2f, true, "seq22 LTR-para RTL-run bulbs never overlap")

    // Part C: Strict Autofill vs Document buffer isolation across password fill, editing, and route switch.
    val docStore = HostDocumentStore("doc/roadmap", "")
    lateinit var afCtrl: AndroidAutofillController
    lateinit var bufCtrl: HostDocumentBufferController
    val docIme = AffineImeController(
      handleProvider = { layoutParityHandle },
      onMutated = {},
      onTextEdited = { t -> bufCtrl.onImeTextEdited(t) },
    )
    afCtrl = AndroidAutofillController(
      sdkInt = 26,
      handleProvider = { layoutParityHandle },
    )
    bufCtrl = HostDocumentBufferController(
      documentStore = docStore,
      imeProvider = { docIme },
      autofillProvider = { afCtrl },
    )
    val nav = AndroidBackDispatcher(
      sdkInt = 34,
      handleProvider = { layoutParityHandle },
      onDestinationChanged = { dest -> if (dest != null) bufCtrl.onRouteChanged(dest) },
    )
    checkEq(nav.openDocument("roadmap"), true, "seq22 open doc/roadmap")
    checkEq(docIme.replaceText(0, docIme.currentText().length, "Project roadmap", 1), true, "seq22 write roadmap text")
    val seqBeforePollutionChecks = docIme.textInputChangeSeq()

    checkEq(afCtrl.registerField(202, 2, 20, 200, 800, 280, true, 0), true, "seq22 register password field")
    bufCtrl.onAutofillFocusChanged(202)
    checkEq(afCtrl.onAutofillValues(mapOf(202 to "s3cr3t!")), 1, "seq22 autofill password s3cr3t!")
    checkEq(docIme.currentText(), "Project roadmap", "seq22 H-S1: autofill MUST NOT overwrite editor block")
    checkEq(docIme.textInputChangeSeq(), seqBeforePollutionChecks, "seq22 H-S1: autofill MUST NOT touch editor undo/seq")
    checkEq(docStore.readDocument("doc/roadmap"), "", "seq22 H-S1: host documentStore keeps zero shadow copy")

    // Switch route while password was focused -> editor block remains 100% unpolluted, password preserved.
    checkEq(nav.openDocument("notes"), true, "seq22 navigate to doc/notes while password focused")
    checkEq(docIme.currentText(), "Project roadmap", "seq22 H-S1: route switch MUST NOT overwrite editor block")
    checkEq(nav.onBackInvoked(), true, "seq22 back to doc/roadmap")
    checkEq(docIme.currentText(), "Project roadmap", "seq22 doc/roadmap untouched across route switch")
    checkEq(docIme.textInputChangeSeq(), seqBeforePollutionChecks, "seq22 route switch MUST NOT pollute undo/seq")
    checkEq(afCtrl.readFormValues()["password"], "s3cr3t!", "seq22 autofill password preserved")

    // Part D: Autofill session exit via commit / cancel / clear leaves editor block untouched.
    val exitModes = listOf("commit", "cancel", "clear")
    for (mode in exitModes) {
      checkEq(afCtrl.registerField(202, 2, 20, 200, 800, 280, true, 0), true, "seq22 ($mode) register password field")
      checkEq(docIme.replaceText(0, docIme.currentText().length, "Doc-$mode", 1), true, "seq22 ($mode) seed doc text")
      val seqSeeded = docIme.textInputChangeSeq()
      bufCtrl.onAutofillFocusChanged(202)
      checkEq(afCtrl.onAutofillValues(mapOf(202 to "f0rm-secret-99")), 1, "seq22 ($mode) autofill secret")
      checkEq(docIme.currentText(), "Doc-$mode", "seq22 ($mode) editor block isolated from form secret")
      when (mode) {
        "commit" -> checkEq(bufCtrl.commitAutofillSession(), true, "seq22 commitAutofillSession")
        "cancel" -> checkEq(bufCtrl.cancelAutofillSession(), true, "seq22 cancelAutofillSession")
        "clear" -> bufCtrl.clearAutofillFields()
      }
      checkEq(bufCtrl.isAutofillFocused(), false, "seq22 ($mode) autofill unfocused after exit")
      checkEq(docIme.currentText(), "Doc-$mode", "seq22 ($mode) editor block unchanged after autofill exit")
      checkEq(docIme.textInputChangeSeq(), seqSeeded, "seq22 ($mode) zero editor mutations during autofill lifecycle")
      checkEq(docIme.currentText().contains("f0rm-secret-99"), false, "seq22 ($mode) no form secret leaked")
    }

    // Masked password field selection must clear document selection overlay while keeping form IME selection,
    // and must block copy/cut from writing masked password plaintext to the system clipboard.
    val maskedClipboard = object : HostClipboard {
      var data: String? = "text copied elsewhere"
      override fun setPlainText(label: String, text: String): Boolean {
        data = text
        return true
      }
      override fun getPlainText(): String? = data
    }
    val maskedSel = AndroidSelectionCoordinator({ layoutParityHandle })
    maskedSel.setViewport(1080f, 2400f, 3f)
    checkEq(afCtrl.registerField(202, 2, 20, 200, 800, 280, true, 0), true, "seq22 masked register password field")
    checkEq(docIme.replaceText(0, docIme.currentText().length, "Hello document", 1), true, "seq22 masked seed doc")
    bufCtrl.onAutofillFocusChanged(202)
    checkEq(bufCtrl.isFocusedAutofillFieldMasked(), true, "seq22 focused password field is masked")
    checkEq(docIme.setSelection(0, 6), true, "seq22 select [0, 6) inside masked password")
    // Mirror MainActivity.onImeMutated suppression when Autofill is focused.
    if (bufCtrl.isAutofillFocused()) {
      maskedSel.clear()
    }
    checkEq(docIme.selectionStart(), 0, "seq22 masked form IME keeps selectionStart=0")
    checkEq(docIme.selectionEnd(), 6, "seq22 masked form IME keeps selectionEnd=6")
    val gMasked = maskedSel.overlayGeometry()!!
    checkEq(gMasked[0], 0f, "seq22 masked password hides document overlay")
    val maskedIc = AffineSurfaceView.createInputConnection(
      handleProvider = { layoutParityHandle },
      onContextMenuAction = { actionId ->
        if (bufCtrl.isAutofillFocused() &&
          (actionId == android.R.id.copy || actionId == android.R.id.cut) &&
          bufCtrl.isFocusedAutofillFieldMasked()
        ) {
          false
        } else {
          val ok = maskedSel.handleContextMenuAction(actionId, docIme, maskedClipboard)
          if (bufCtrl.isAutofillFocused()) maskedSel.clear()
          ok
        }
      },
    )
    checkEq(maskedIc.performContextMenuAction(android.R.id.copy), false, "seq22 masked copy blocked")
    checkEq(maskedIc.performContextMenuAction(android.R.id.cut), false, "seq22 masked cut blocked")
    checkEq(maskedClipboard.data, "text copied elsewhere", "seq22 clipboard untouched by masked copy/cut")
    checkEq(bufCtrl.commitAutofillSession(), true, "seq22 exit masked autofill session")
    checkEq(docIme.currentText(), "Hello document", "seq22 doc restored after masked autofill exit")
    checkEq(docIme.setSelection(0, 5), true, "seq22 select [0, 5) in restored doc")
    checkEq(maskedIc.performContextMenuAction(android.R.id.copy), true, "seq22 doc copy works after exit")
    checkEq(maskedClipboard.data, "Hello", "seq22 doc copy wrote Hello to clipboard")

    // Part E: Mixed-direction run boundary disambiguation ("A אבג B") where RTL start offset 2
    // and LTR start offset 5 share one visual X coordinate.
    val bidiBoundaryLayout = object : TextLayoutAuthority {
      override var cachedText: String = "A \u05d0\u05d1\u05d2 B"
      private val originX = 60f
      private val originY = 200f
      private val lineH = 56f
      private val step = 28f
      // Visual X positions for "A אבג B" (len 7):
      // 0='A'[0..28], 1=' '[28..56], RTL run [2..5) occupies [56..140] (2->140, 3->112, 4->84, 5->56),
      // LTR run [5..7) occupies [140..196] (5->140, 6->168, 7->196).
      // Notice offset 2 (secondary) and offset 5 (primary) share visual X = originX + 140f!
      private fun primX(off: Int): Float = when (off) {
        0 -> 0f
        1 -> step
        2 -> step * 2f
        3 -> step * 4f
        4 -> step * 3f
        5 -> step * 5f
        6 -> step * 6f
        else -> step * 7f
      }
      private fun secX(off: Int): Float = when (off) {
        2 -> step * 5f
        5 -> step * 2f
        else -> primX(off)
      }
      override fun ensureLayoutReady(text: String, viewportWidthPx: Int, density: Float): Boolean {
        cachedText = text
        return true
      }
      override fun caretBounds(
        utf16Offset: Int,
        isSelectionEnd: Boolean,
        selStart: Int,
        selEnd: Int,
      ): CaretBounds {
        val inRtlRun = if (selStart < selEnd) {
          val idx = if (isSelectionEnd) (utf16Offset - 1).coerceIn(selStart, cachedText.length - 1) else utf16Offset
          idx in 2..4
        } else {
          false
        }
        val lx = if (inRtlRun) secX(utf16Offset) else primX(utf16Offset)
        return CaretBounds(originX + lx, originY, originY + lineH, 0, false)
      }
      override fun selectionEndCarets(selStart: Int, selEnd: Int): Pair<CaretBounds, CaretBounds> =
        caretBounds(selStart, false, selStart, selEnd) to caretBounds(selEnd, true, selStart, selEnd)
      override fun closestOffset(x: Float, y: Float): Int = closestOffset(x, y, -1)
      override fun closestOffset(x: Float, y: Float, preferredOffset: Int): Int {
        val localX = x - originX
        val snapTol = minOf(6f, step * 0.35f)
        if (preferredOffset in 0..cachedText.length) {
          if (kotlin.math.abs(localX - primX(preferredOffset)) <= snapTol ||
            kotlin.math.abs(localX - secX(preferredOffset)) <= snapTol
          ) {
            return preferredOffset
          }
        }
        // Ambiguous point at step*5 always returns 5 when preferredOffset is not matched.
        return when {
          localX < step * 0.5f -> 0
          localX < step * 1.5f -> 1
          localX < step * 2.5f -> 2
          localX < step * 3.5f -> 4
          localX < step * 4.5f -> 3
          localX < step * 5.5f -> 5
          localX < step * 6.5f -> 6
          else -> 7
        }
      }
    }
    val bidiGesture = SelectionGestureController(
      coordinator = sel,
      layoutAuthority = bidiBoundaryLayout,
      selectionStartProvider = { ime.selectionStart() },
      selectionEndProvider = { ime.selectionEnd() },
      onSelectionChanged = { lo, hi -> ime.setSelection(lo, hi) },
    )
    checkEq(ime.replaceText(0, ime.currentText().length, "A \u05d0\u05d1\u05d2 B", 1), true, "seq22 seed mixed BiDi boundary text")
    // Case 1: [2, 5) start handle at shared boundary X -> stationary MOVE(0px) stays [2, 5), inward drag shrinks to [3, 5).
    checkEq(ime.setSelection(2, 5), true, "seq22 select RTL [2, 5)")
    bidiGesture.syncSelectionFromLayout(ime.currentText(), 2, 5, 1080, 3f)
    val gRtl = sel.overlayGeometry()!!
    checkEq(bidiGesture.onDown(gRtl[5], gRtl[6], 3f), 1, "seq22 hit RTL [2, 5) start handle")
    checkEq(bidiGesture.onMove(gRtl[5], gRtl[6]), true, "seq22 RTL [2, 5) 0px move")
    checkEq(ime.selectionStart(), 2, "seq22 RTL [2, 5) 0px move preserves start=2")
    checkEq(ime.selectionEnd(), 5, "seq22 RTL [2, 5) 0px move preserves end=5")
    checkEq(bidiGesture.onMove(gRtl[5] - 28f, gRtl[6]), true, "seq22 RTL [2, 5) inward 1-glyph drag")
    checkEq(bidiGesture.onUp(1080, 3f), true, "seq22 RTL [2, 5) release")
    checkEq(ime.selectionStart(), 3, "seq22 RTL [2, 5) inward drag shrinks to start=3")
    checkEq(ime.selectionEnd(), 5, "seq22 RTL [2, 5) inward drag keeps end=5")

    // Case 2: [5, 7) start handle at shared boundary X -> stationary MOVE(0px) stays [5, 7), inward drag shrinks to [6, 7).
    checkEq(ime.setSelection(5, 7), true, "seq22 select LTR [5, 7)")
    bidiGesture.syncSelectionFromLayout(ime.currentText(), 5, 7, 1080, 3f)
    val gLtr = sel.overlayGeometry()!!
    checkEq(bidiGesture.onDown(gLtr[5], gLtr[6], 3f), 1, "seq22 hit LTR [5, 7) start handle")
    checkEq(bidiGesture.onMove(gLtr[5], gLtr[6]), true, "seq22 LTR [5, 7) 0px move")
    checkEq(ime.selectionStart(), 5, "seq22 LTR [5, 7) 0px move preserves start=5")
    checkEq(ime.selectionEnd(), 7, "seq22 LTR [5, 7) 0px move preserves end=7")
    checkEq(bidiGesture.onMove(gLtr[5] + 28f, gLtr[6]), true, "seq22 LTR [5, 7) inward 1-glyph drag")
    checkEq(bidiGesture.onUp(1080, 3f), true, "seq22 LTR [5, 7) release")
    checkEq(ime.selectionStart(), 6, "seq22 LTR [5, 7) inward drag shrinks to start=6")
    checkEq(ime.selectionEnd(), 7, "seq22 LTR [5, 7) inward drag keeps end=7")
  } finally {
    NativeBridge.nativeDestroyHost(layoutParityHandle)
  }

  // Sequence 23: Real JNI parity for [D-1] IPv6 DataStore key and Keystore alias unity (the
  // `0.27.5` entry that the cloud runtime imports) and [D-2] bare `local-auth` single-key
  // FreshInstall classification with verbatim rollback preservation.
  val seq23Dir = java.nio.file.Files.createTempDirectory("affine-android-seq23-").toFile()
  val seq23Handle = NativeBridge.nativeCreateHost()
  try {
    val seq23Cipher = AuthTokenCipher(
      keyProvider = InMemoryAesKeyProvider(),
      explicitIvForJvm = true,
    )
    val ipv6Endpoint = "https://[::1]:8443"
    val ipv6Json = """{"version":1,"tokenType":"Bearer","accessToken":"acc-ipv6-1","accessExpiresAt":1700003600000,"refreshToken":"ref-ipv6-1","session":{"id":"sess-ipv6-1"}}"""
    checkEq(
      NativeBridge.nativeAuthTokenKey(ipv6Endpoint),
      "auth-token:https://::1:8443",
      "seq23 nativeAuthTokenKey strips IPv6 brackets in parity with keystore alias",
    )
    checkEq(
      NativeBridge.nativeKeystoreAlias(ipv6Endpoint),
      NativeBridge.nativeKeystoreAlias("https://::1:8443"),
      "seq23 keystore alias shares the unbracketed key",
    )
    val ipv6Envelope = seq23Cipher.encrypt(ipv6Endpoint, ipv6Json)
    checkEq(
      NativeBridge.nativeDataStoreSetString(seq23Dir.absolutePath, NativeBridge.nativeAuthTokenKey(ipv6Endpoint), ipv6Envelope),
      true,
      "seq23 DataStore persists the IPv6 session under auth-token:https://::1:8443",
    )
    val rawDisk = NativeBridge.nativeDataStoreGetString(seq23Dir.absolutePath, "auth-token:https://::1:8443")
    checkEq(rawDisk?.startsWith("v1:"), true, "seq23 stored IPv6 session is a v1 envelope")
    checkEq(
      seq23Cipher.open("https://::1:8443", rawDisk!!),
      OpenResult.Plaintext(ipv6Json),
      "seq23 the unbracketed legacy key opens the bracketed endpoint's envelope",
    )

    // Bare `local-auth` single key classifies as FreshInstall (canCreateDefaultWorkspace == true,
    // 0 workspaces mounted) while preserving `"local-auth": "\"tok\""` verbatim in write-back plan.
    val bareAuthPayload = """{"origin":"https://localhost","length":1,"keys":["local-auth"],"entries":{"local-auth":"\"tok\""},"idbTouchCount":0}"""
    checkEq(
      NativeBridge.nativeImportLegacyLocalStorageProbe(seq23Handle, bareAuthPayload, ""),
      true,
      "seq23 bare local-auth probe succeeds",
    )
    checkEq(
      NativeBridge.nativeCanCreateDefaultWorkspace(seq23Handle),
      true,
      "seq23 bare local-auth classifies as FreshInstall (canCreateDefaultWorkspace=true)",
    )
    checkEq(
      NativeBridge.nativeGetAllowlistedWorkspaceIdsJson(seq23Handle),
      "[]",
      "seq23 bare local-auth mounts 0 workspaces",
    )
    val bareWriteback = NativeBridge.nativePlanLegacyLocalStorageWriteBack(seq23Handle)
    checkEq(
      bareWriteback != null && bareWriteback.contains("\"local-auth\":\"\\\"tok\\\"\""),
      true,
      "seq23 bare local-auth preserved verbatim in rollback writeback plan",
    )
  } finally {
    NativeBridge.nativeDestroyHost(seq23Handle)
    seq23Dir.deleteRecursively()
  }

  // 24. S6 native GPU editor mount: H-A1 Gboard composing region, H-S1 Markdown transform &
  // getExtractedText, H-S2 change sequence & block hash, sendKeyEvent block split/merge, and T1 readonly.
  withHost { ic, ime ->
    // H-A1: Gboard backspace-into-word (" hello" -> setComposingRegion(1, 6) -> setComposingText("hellos"))
    checkEq(ic.commitText(" hello", 1), true, "seq24 commit ' hello'")
    checkEq(ic.setComposingRegion(1, 6), true, "seq24 setComposingRegion(1, 6)")
    checkEq(ime.composingStart(), 1, "seq24 composingStart 1")
    checkEq(ime.composingEnd(), 6, "seq24 composingEnd 6")
    checkEq(ic.setComposingText("hellos", 1), true, "seq24 setComposingText('hellos')")
    checkEq(ime.readText(), " hellos", "seq24 Gboard composing region must not duplicate 'hello'")
    checkEq(ic.finishComposingText(), true, "seq24 finishComposingText")

    // H-S1: authoritative editor text and collapsed selection after Gboard composing edit
    checkEq(ime.readText(), " hellos", "seq24 authoritative text after composing")
    checkEq(ime.selectionStart(), 7, "seq24 authoritative selectionStart == 7")
    checkEq(ime.selectionEnd(), 7, "seq24 authoritative selectionEnd == 7")

    // sendKeyEvent: KEYCODE_ENTER splits block, KEYCODE_DEL at block start merges back
    val seqBefore = ime.textInputChangeSeq()
    val blockBefore = ime.focusedBlockHash()
    checkEq(ime.sendKeyEvent(66, false, false, false), true, "seq24 KEYCODE_ENTER splits block")
    checkEq(ime.readText(), "", "seq24 new split block is empty")
    checkEq(ime.textInputChangeSeq() > seqBefore, true, "seq24 H-S2 change seq increments on split")
    checkEq(ime.focusedBlockHash() != blockBefore, true, "seq24 H-S2 focused block hash changes on split")
    checkEq(ime.sendKeyEvent(67, false, false, false), true, "seq24 KEYCODE_DEL merges with previous block")
    checkEq(ime.readText(), " hellos", "seq24 block-start DEL merges back to ' hellos'")

    for (codePoints in listOf(false, true)) {
      fun delete(before: Int, after: Int): Boolean =
        if (codePoints) ic.deleteSurroundingTextInCodePoints(before, after)
        else ic.deleteSurroundingText(before, after)

      val firstParagraph = ime.focusedBlockHash()
      checkEq(ic.commitText("\r\n", 1), true, "seq24 CRLF splits block")
      checkEq(ic.commitText("tail", 1), true, "seq24 seed next paragraph")
      checkEq(ic.setSelection(0, 0), true, "seq24 select paragraph start")
      checkEq(delete(1, 0), true, "seq24 surrounding Backspace")
      checkEq(ime.readText(), " hellostail", "seq24 surrounding Backspace merges")
      checkEq(ime.focusedBlockHash(), firstParagraph, "seq24 merge focuses first paragraph")

      checkEq(ic.commitText("\n", 1), true, "seq24 split again at the seam")
      checkEq(ime.sendKeyEvent(21, false, false, false), true, "seq24 move to first paragraph end")
      checkEq(delete(0, 1), true, "seq24 surrounding forward Delete")
      checkEq(ime.readText(), " hellostail", "seq24 surrounding forward Delete merges")
      checkEq(ime.selectionStart(), 7, "seq24 merge keeps the caret at the seam")
      checkEq(delete(0, 4), true, "seq24 remove tail within the merged paragraph")
      checkEq(ime.readText(), " hellos", "seq24 restore initial text for the next API")
    }
  }

  val seq24Handle = NativeBridge.nativeCreateHost()
  try {
    NativeBridge.nativeSetFormFactor(seq24Handle, 390)
    checkEq(NativeBridge.nativeIsEdgelessReadonly(seq24Handle), true, "seq24 Phone edgeless_readonly")
    checkEq(NativeBridge.nativeIsDatabaseReadonly(seq24Handle), true, "seq24 Phone database_readonly")
    NativeBridge.nativeSetFormFactor(seq24Handle, 720)
    checkEq(NativeBridge.nativeIsEdgelessReadonly(seq24Handle), true, "seq24 Tablet edgeless_readonly")
    checkEq(NativeBridge.nativeIsDatabaseReadonly(seq24Handle), true, "seq24 Tablet database_readonly")
  } finally {
    NativeBridge.nativeDestroyHost(seq24Handle)
  }

  // 25. AutofillVirtualInputConnection tracks composingRange across Gboard composing updates
  // without exponential text duplication and never writes into the Rust document buffer.
  val seq25Handle = NativeBridge.nativeCreateHost()
  try {
    val ime25 = AffineImeController({ seq25Handle })
    checkEq(ime25.commitText("doc-safe", 1), true, "seq25 seed document text")
    val mockBackend25 = object : AutofillPlatformBackend {
      override fun notifyViewEntered(autofillId: Int, left: Int, top: Int, right: Int, bottom: Int) {}
      override fun notifyViewExited(autofillId: Int) {}
      override fun notifyValueChanged(autofillId: Int, text: String) {}
      override fun commit() {}
      override fun cancel() {}
    }
    val af25 = AndroidAutofillController(28, { seq25Handle }, mockBackend25)
    checkEq(af25.registerField(1, 0, 10, 20, 300, 48, false, 0), true, "seq25 register field")
    af25.onFieldFocusChanged(1)
    val afIc = app.affine.pro.host.AutofillVirtualInputConnection(af25)
    checkEq(afIc.setComposingText("a", 1), true, "seq25 setComposingText('a')")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "a", "seq25 composing 'a'")
    checkEq(afIc.setComposingText("al", 1), true, "seq25 setComposingText('al')")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "al", "seq25 composing 'al' replaces 'a'")
    checkEq(afIc.setComposingText("ali", 1), true, "seq25 setComposingText('ali')")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "ali", "seq25 composing 'ali' replaces 'al'")
    checkEq(afIc.commitText("alice", 1), true, "seq25 commitText('alice')")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "alice", "seq25 committed value is exactly 'alice'")
    checkEq(afIc.finishComposingText(), true, "seq25 finishComposingText")
    checkEq(afIc.deleteSurroundingText(1, 0), true, "seq25 deleteSurroundingText(1, 0)")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "alic", "seq25 delete trims last char")
    checkEq(ime25.readText(), "doc-safe", "seq25 autofill IC never mutates document buffer")

    // Cross-focus generation isolation: switching to field 2 invalidates field 1's IC,
    // and focusing an autofill field invalidates a previously bound document IC.
    checkEq(af25.registerField(2, 2, 10, 80, 300, 48, true, 0), true, "seq25 register field 2")
    var restarts = 0
    af25.onFocusGenerationChanged = { restarts += 1 }
    val staleDocGen = af25.currentFocusGeneration()
    var contextMenuCalls = 0
    val staleDocIc = app.affine.pro.host.AffineInputConnection(
      ime25,
      onContextMenuAction = {
        contextMenuCalls += 1
        true
      },
      isActiveSession = { af25.focusedFieldId() == null && af25.currentFocusGeneration() == staleDocGen },
    )
    af25.onFieldFocusChanged(2)
    checkEq(restarts >= 1, true, "seq25 focus switch bumps generation and requests restartInput")
    checkEq(afIc.commitText("STALE", 1), false, "seq25 stale field 1 IC rejected after focus switch to field 2")
    checkEq(afIc.setSelection(0, 1), false, "seq25 stale field 1 IC setSelection rejected")
    checkEq(afIc.setComposingRegion(0, 1), false, "seq25 stale field 1 IC setComposingRegion rejected")
    checkEq(af25.resolveVirtualFieldValueForStructure(1), "alic", "seq25 field 1 value untouched by stale IC")
    checkEq(af25.resolveVirtualFieldValueForStructure(2), null, "seq25 field 2 value untouched by stale field 1 IC")
    checkEq(staleDocIc.commitText("LEAK", 1), false, "seq25 stale doc IC rejected while autofill focused")
    checkEq(staleDocIc.setSelection(0, 3), false, "seq25 stale doc IC setSelection rejected while autofill focused")
    checkEq(
      staleDocIc.performContextMenuAction(android.R.id.cut),
      false,
      "seq25 stale doc IC performContextMenuAction rejected while autofill focused",
    )
    checkEq(contextMenuCalls, 0, "seq25 stale doc IC never invokes context menu callback")
    checkEq(
      staleDocIc.sendKeyEvent(null),
      false,
      "seq25 stale doc IC sendKeyEvent rejected while autofill focused",
    )
    checkEq(ime25.readText(), "doc-safe", "seq25 document buffer untouched by stale doc IC")
  } finally {
    NativeBridge.nativeDestroyHost(seq25Handle)
  }

  // Sequence 26: Code block toggles EditorInfo.inputType to NO_SUGGESTIONS (no CAP_SENTENCES/AUTO_CORRECT).
  val seq26Handle = NativeBridge.nativeCreateHost()
  try {
    NativeBridge.nativeResetEmptyDocument(seq26Handle)
    val proseCodeMode = NativeBridge.nativeWantsCodeInput(seq26Handle)
    checkEq(proseCodeMode, false, "seq26 prose wantsCodeInput=false")
    val proseInputType = AffineSurfaceView.resolveDocumentInputType(proseCodeMode)
    checkEq(
      (proseInputType and android.text.InputType.TYPE_TEXT_FLAG_CAP_SENTENCES) != 0,
      true,
      "seq26 prose inputType enables CAP_SENTENCES",
    )
    val ic26 = AffineSurfaceView.createInputConnection(handleProvider = { seq26Handle })
    ic26.commitText("``` ", 1)
    val codeMode = NativeBridge.nativeWantsCodeInput(seq26Handle)
    checkEq(codeMode, true, "seq26 code block wantsCodeInput=true")
    val codeInputType = AffineSurfaceView.resolveDocumentInputType(codeMode)
    checkEq(
      (codeInputType and android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS) != 0,
      true,
      "seq26 code inputType enables NO_SUGGESTIONS",
    )
    checkEq(
      (codeInputType and (android.text.InputType.TYPE_TEXT_FLAG_CAP_SENTENCES or android.text.InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)) == 0,
      true,
      "seq26 code inputType disables CAP_SENTENCES and AUTO_CORRECT",
    )
  } finally {
    NativeBridge.nativeDestroyHost(seq26Handle)
  }

  // Sequence 27: Android native island (ShareIntentBridge) non-destructive block & SQLite ingestion:
  //   - Scheme allowlist (`http(s)://` for URLs, `content://`/`http(s)://` + non-empty bytes for images; rejects `file://`)
  //   - Preserves active word selection (`[6, 12)` = `"native"`) and focused paragraph text untouched (zero IME typing)
  //   - Read-only page leaves queued shares intact (`pendingCount > 0`) until unlocked
  //   - Appends real BlockSuite `affine:bookmark`, `affine:paragraph` (`quote`), and SHA-256 `affine:image` blocks
  //   - Commits atomically into mounted SQLite workspace (`blobs` + `updates` + `share_ingest_receipts`) and survives reopen
  val seq27Handle = NativeBridge.nativeCreateHost()
  val seq27Dir = java.nio.file.Files.createTempDirectory("affine-share-sqlite-").toFile()
  try {
    val png1x1 = byteArrayOf(
      0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
      0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    )
    checkEq(
      NativeBridge.nativeShareEnqueue(seq27Handle, "bad-1", ShareIntentBridge.KIND_URL, "Bad", "javascript:alert(1)", "text/plain"),
      false,
      "seq27 rejects non-http(s) share URL",
    )
    checkEq(
      NativeBridge.nativeShareEnqueueBytes(seq27Handle, "bad-file-img", ShareIntentBridge.KIND_IMAGE, "Secret", "file:///sdcard/secret.png", "image/png", png1x1),
      false,
      "seq27 rejects file:// image URI",
    )
    checkEq(
      NativeBridge.nativeShareEnqueue(seq27Handle, "bad-empty-img", ShareIntentBridge.KIND_IMAGE, "Empty", "content://media/external/images/media/1", "image/png"),
      false,
      "seq27 rejects image without resolved bytes",
    )
    checkEq(
      NativeBridge.nativeShareEnqueue(seq27Handle, "share-1", ShareIntentBridge.KIND_URL, "AFFiNE", "https://affine.pro", "text/plain"),
      true,
      "seq27 accepts https share URL",
    )
    checkEq(NativeBridge.nativeSharePendingCount(seq27Handle), 1, "seq27 pendingCount == 1")
    val drained = NativeBridge.nativeShareDrainJson(seq27Handle) ?: ""
    checkEq(drained.contains("https://affine.pro"), true, "seq27 drained JSON contains shared URL")
    checkEq(NativeBridge.nativeSharePendingCount(seq27Handle), 0, "seq27 pendingCount == 0 after drain")

    // Prepare active paragraph `"Hello native world"` with word `"native"` selected (`[6, 12)`).
    NativeBridge.nativeResetEmptyDocument(seq27Handle)
    val ime27 = AffineImeController { seq27Handle }
    checkEq(ime27.commitText("Hello native world", 1), true, "seq27 seed paragraph text")
    checkEq(ime27.setSelection(6, 12), true, "seq27 select word 'native' [6, 12)")
    checkEq(ime27.selectionStart(), 6, "seq27 pre-share selectionStart == 6")
    checkEq(ime27.selectionEnd(), 12, "seq27 pre-share selectionEnd == 12")

    // Enqueue URL + Image (`ACTION_SEND`) and 2 Images + Text (`ACTION_SEND_MULTIPLE` + text).
    val shareBridge = ShareIntentBridge(handleProvider = { seq27Handle })
    val streamBytes = mapOf(
      "content://media/external/images/media/42" to png1x1,
      "content://media/1" to png1x1,
      "content://media/2" to png1x1,
    )
    val enqueuedBoth = shareBridge.enqueueParsedPayloads(
      action = "android.intent.action.SEND",
      mimeType = "image/png",
      subject = "Caption + Image",
      text = "https://affine.pro/shared",
      streamUris = listOf("content://media/external/images/media/42"),
      streamBytes = streamBytes,
      idPrefix = "main-send",
    )
    checkEq(enqueuedBoth, 2, "seq27 ACTION_SEND with EXTRA_TEXT + EXTRA_STREAM enqueues both")
    val enqueuedText = shareBridge.enqueueParsedPayloads(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "",
      text = "SHAREDTEXT",
      streamUris = emptyList(),
      idPrefix = "main-text",
    )
    checkEq(enqueuedText, 1, "seq27 plain text share enqueued")
    val enqueuedMulti = shareBridge.enqueueParsedPayloads(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/*",
      subject = "Gallery",
      text = null,
      streamUris = listOf("content://media/1", "content://media/2"),
      streamBytes = streamBytes,
      idPrefix = "main-multi",
    )
    checkEq(enqueuedMulti, 2, "seq27 ACTION_SEND_MULTIPLE enqueues all stream URIs")
    checkEq(shareBridge.pendingCount(), 5, "seq27 ShareIntentBridge pendingCount == 5")

    // 1) Standalone editor mode (no SQLite workspace connected yet):
    //    - Read-only page guard leaves shares queued and drainStagedQueue never re-enqueues an already staged intent;
    //    - Partial failure (0-byte invalid image) marks ONLY actually committed share IDs consumed.
    NativeBridge.nativeSetPageReadonly(seq27Handle, true)
    checkEq(
      NativeBridge.nativeIngestSharedItems(seq27Handle, "", "", 1_795_900_000_000L),
      0,
      "seq27 read-only page leaves shares queued",
    )
    checkEq(shareBridge.pendingCount(), 5, "seq27 pendingCount remains 5 when blocked by read-only")

    shareBridge.stageDescriptor(
      ShareIntentBridge.PendingShareDescriptor(
        action = "android.intent.action.SEND",
        mimeType = "text/plain",
        subject = "Readonly Retry Once",
        text = "https://affine.pro/readonly-once",
        streamUris = emptyList(),
        rawUris = emptyList(),
        idPrefix = null,
      ),
    )
    val drainReadonly = {
      shareBridge.drainStagedQueue(
        isReady = { true },
        resolveStreamAsync = { _, cb -> cb(emptyMap()) },
        ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, "", "", 1_795_900_000_100L) },
      )
    }
    drainReadonly()
    drainReadonly()
    checkEq(shareBridge.pendingCount(), 6, "seq27 retry while read-only never duplicate-enqueues staged intent")

    // Zero-byte attachment is rejected at the enqueue gate; valid PDF attachment is accepted and committed.
    checkEq(
      NativeBridge.nativeShareEnqueueBytes(
        seq27Handle,
        "main-empty-bad-img",
        ShareIntentBridge.KIND_IMAGE,
        "Empty",
        "content://media/empty",
        "image/png",
        ByteArray(0),
      ),
      false,
      "seq27 zero-byte image rejected at enqueue gate",
    )
    val pdfSample = "%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n".toByteArray(Charsets.UTF_8)
    checkEq(
      shareBridge.enqueueParsedPayloads(
        action = "android.intent.action.SEND",
        mimeType = "application/pdf",
        subject = "Spec.pdf",
        text = null,
        streamUris = listOf("content://media/external/file/99"),
        streamBytes = mapOf("content://media/external/file/99" to pdfSample),
        idPrefix = "main-pdf",
      ),
      1,
      "seq27 PDF share enqueued as KIND_PDF",
    )
    checkEq(shareBridge.pendingCount(), 7, "seq27 pendingCount == 7 before standalone live ingest")

    // Persistent ShareDiskInbox: stays on disk while read-only blocks ingest, removes ONLY after commit,
    // and returns null when stream bytes fail to resolve (so ShareReceiverActivity surfaces failure Toast).
    val diskInboxDir = java.io.File(seq27Dir, "share-inbox")
    val diskInbox = ShareDiskInbox(diskInboxDir)
    checkEq(
      diskInbox.writeBatch(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "Unreadable",
        text = null,
        streamUris = listOf("content://media/unreadable"),
        streamBytes = emptyMap(),
        batchId = "bad-batch",
      ),
      null,
      "seq27 unreadable attachment share returns null batch (triggers failure Toast)",
    )
    checkEq(
      ShareIntentBridge.isHistoryLaunch(0x00100000),
      true,
      "seq27 FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY detected and suppressed",
    )
    val persistedBatch = diskInbox.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "InboxDoc.pdf",
      text = "https://affine.pro/from-disk-inbox",
      streamUris = listOf("content://media/external/file/100"),
      streamBytes = mapOf("content://media/external/file/100" to pdfSample),
      batchId = "disk-batch-1",
      createdAtMs = 1_795_900_000_150L,
    )
    checkEq(persistedBatch != null && persistedBatch.items.size == 2, true, "seq27 disk inbox persisted URL + PDF batch")
    // Standalone inbox created first so read-only retention & standalone live delivery run on
    // `standaloneInbox`, while `diskInbox` (`disk-batch-1`) stays strictly untouched across
    // `PendingBootstrap` and transient probe/mount failure until `DurableWorkspace(wsKey27)` mounts!
    val standaloneInboxDir = java.io.File(seq27Dir, "standalone-share-inbox")
    val standaloneInbox = ShareDiskInbox(standaloneInboxDir)
    val standaloneBatch = standaloneInbox.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "StandaloneOnce.pdf",
      text = "https://affine.pro/standalone-once",
      streamUris = listOf("content://media/external/file/101"),
      streamBytes = mapOf("content://media/external/file/101" to pdfSample),
      batchId = "standalone-batch-1",
      createdAtMs = 1_795_900_000_155L,
    )
    checkEq(standaloneBatch != null && standaloneBatch.items.size == 2, true, "seq27 standalone inbox persisted batch")

    val trueStandaloneOutcome = BootstrapOutcome(
      imported = true,
      canCreateDefaultWorkspace = true,
      connectedWorkspaceKeys = emptyList(),
      failedWorkspaceIds = emptyList(),
      preservedLocalWorkspaceRaw = null,
    )
    val blockedDiskCommitted = shareBridge.drainDiskInbox(
      inbox = standaloneInbox,
      drainTargetProvider = { ShareIntentBridge.resolveDrainTarget(true, trueStandaloneOutcome) },
      isReady = { true },
      ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, "", "", 1_795_900_000_160L) },
    )
    checkEq(blockedDiskCommitted, 0, "seq27 disk inbox drain while read-only commits 0")
    checkEq(
      standaloneInbox.listPendingBatches().size,
      1,
      "seq27 standalone inbox manifest retained on disk when page is read-only",
    )

    NativeBridge.nativeSetPageReadonly(seq27Handle, false)

    // Pre-bootstrap, failed probe (`imported=false`), and failed workspace mount (`failedWorkspaceIds`
    // non-empty) ALL map via `ShareIntentBridge.resolveDrainTarget` to `PendingBootstrap` so `diskInbox`
    // (`disk-batch-1` + PDF attachment) is NEVER prematurely deleted or consumed into the demo doc!
    val failedProbeOutcome = BootstrapOutcome(
      imported = false,
      canCreateDefaultWorkspace = false,
      connectedWorkspaceKeys = emptyList(),
      failedWorkspaceIds = emptyList(),
      preservedLocalWorkspaceRaw = null,
    )
    val failedMountOutcome = BootstrapOutcome(
      imported = true,
      canCreateDefaultWorkspace = false,
      connectedWorkspaceKeys = emptyList(),
      failedWorkspaceIds = listOf("ws-share-27"),
      preservedLocalWorkspaceRaw = "[\"ws-share-27\"]",
    )
    val corruptLegacyOutcome = BootstrapOutcome(
      imported = true,
      canCreateDefaultWorkspace = false,
      connectedWorkspaceKeys = emptyList(),
      failedWorkspaceIds = emptyList(),
      preservedLocalWorkspaceRaw = "corrupt-json",
    )
    for ((label, target) in listOf(
      "pre-bootstrap" to ShareIntentBridge.resolveDrainTarget(false, null),
      "probe-failed" to ShareIntentBridge.resolveDrainTarget(true, failedProbeOutcome),
      "mount-failed" to ShareIntentBridge.resolveDrainTarget(true, failedMountOutcome),
      "corrupt-legacy" to ShareIntentBridge.resolveDrainTarget(true, corruptLegacyOutcome),
    )) {
      checkEq(
        target,
        ShareIntentBridge.ShareDrainTarget.PendingBootstrap,
        "seq27 resolveDrainTarget($label) == PendingBootstrap",
      )
      val drained = shareBridge.drainDiskInbox(
        inbox = diskInbox,
        drainTargetProvider = { target },
        isReady = { true },
        ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, "", "", 1_795_900_000_180L) },
      )
      checkEq(drained, 0, "seq27 $label drains 0 items from diskInbox")
    }
    val persistedAttachmentNames = persistedBatch!!.items.mapNotNull { it.attachmentFileName }
    checkEq(
      diskInbox.listPendingBatches().size == 1 &&
        persistedAttachmentNames.isNotEmpty() &&
        persistedAttachmentNames.all { java.io.File(diskInboxDir, it).isFile } &&
        persistedBatch.items.none { NativeBridge.nativeShareIsConsumed(seq27Handle, it.id) },
      true,
      "seq27 disk-batch-1 manifest & PDF attachment preserved untouched across pre-bootstrap and mount failure",
    )

    // Healthy standalone (`resolveDrainTarget(true, trueStandaloneOutcome)` == `EphemeralStandalone`):
    // delivers into the live in-memory document AND deletes `standaloneInbox` immediately!
    val standaloneCommitted = shareBridge.drainDiskInbox(
      inbox = standaloneInbox,
      drainTargetProvider = { ShareIntentBridge.resolveDrainTarget(true, trueStandaloneOutcome) },
      isReady = { true },
      ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, "", "", 1_795_900_000_200L) },
    )
    checkEq(standaloneCommitted, 9, "seq27 standalone live ingest commits all 9 valid items (7 staged + 2 standalone inbox)")
    checkEq(shareBridge.pendingCount(), 0, "seq27 queue clean after standalone live ingest")
    checkEq(
      NativeBridge.nativeShareIsDurablyCommitted(seq27Handle, "", "standalone-batch-1-0"),
      false,
      "seq27 unmounted workspace reports nativeShareIsDurablyCommitted == false",
    )
    checkEq(
      standaloneInbox.listPendingBatches().isEmpty() &&
        (standaloneInboxDir.listFiles()?.none { it.isFile } ?: true),
      true,
      "seq27 EphemeralStandalone deletes disk batch immediately after live in-memory delivery",
    )
    checkEq(
      NativeBridge.nativeShareIsConsumed(seq27Handle, "standalone-batch-1-0") &&
        NativeBridge.nativeShareIsConsumed(seq27Handle, "standalone-batch-1-pdf-0"),
      true,
      "seq27 nativeShareIsConsumed confirms both standalone-inbox item IDs delivered in session",
    )
    checkEq(
      !NativeBridge.nativeShareIsConsumed(seq27Handle, "disk-batch-1-0") &&
        diskInbox.listPendingBatches().size == 1,
      true,
      "seq27 disk-batch-1 still untouched on disk waiting for DurableWorkspace mount recovery",
    )

    // Simulate 3 consecutive force-stop + cold restarts on the standalone APK (brand-new native
    // host + brand-new ShareIntentBridge against the same standaloneInboxDir): zero replay!
    repeat(3) { restartIdx ->
      val coldHandle = NativeBridge.nativeCreateHost()
      try {
        val coldBridge = ShareIntentBridge { coldHandle }
        val replayed = coldBridge.drainDiskInbox(
          inbox = standaloneInbox,
          drainTargetProvider = { ShareIntentBridge.resolveDrainTarget(true, trueStandaloneOutcome) },
          isReady = { true },
          ingestNative = { NativeBridge.nativeIngestSharedItems(coldHandle, "", "", 1_795_900_000_300L + restartIdx) },
        )
        checkEq(replayed, 0, "seq27 standalone cold restart #${restartIdx + 1} replays 0 items")
        val coldSnap = NativeBridge.nativeGetActivePageSnapshotJson(coldHandle) ?: ""
        checkEq(
          coldSnap.contains("standalone-once"),
          false,
          "seq27 standalone cold restart #${restartIdx + 1} snapshot has zero duplicate shared bookmark",
        )
      } finally {
        NativeBridge.nativeDestroyHost(coldHandle)
      }
    }

    // Selection `[6, 12)` (`"native"`) and focused paragraph `"Hello native world"` MUST remain 100% untouched!
    checkEq(
      NativeBridge.nativeGetUtf16Text(seq27Handle),
      "Hello native world",
      "seq27 focused paragraph text untouched (zero IME typing at caret)",
    )
    checkEq(ime27.selectionStart(), 6, "seq27 selectionStart [6, 12) preserved across standalone share")
    checkEq(ime27.selectionEnd(), 12, "seq27 selectionEnd [6, 12) preserved across standalone share")

    val sha256Digest = java.security.MessageDigest.getInstance("SHA-256").digest(png1x1)
    val expectedBlobKey = java.util.Base64.getEncoder().encodeToString(sha256Digest)
      .replace('+', '-')
      .replace('/', '_')
    val liveSnapJson = NativeBridge.nativeGetActivePageSnapshotJson(seq27Handle) ?: ""
    checkEq(liveSnapJson.contains("affine:bookmark"), true, "seq27 standalone snapshot has real affine:bookmark block")
    checkEq(liveSnapJson.contains("https://affine.pro/shared"), true, "seq27 standalone snapshot has shared URL")
    checkEq(liveSnapJson.contains("SHAREDTEXT"), true, "seq27 standalone snapshot has shared quote text")
    checkEq(liveSnapJson.contains("affine:image"), true, "seq27 standalone snapshot has real affine:image block")
    checkEq(liveSnapJson.contains(expectedBlobKey), true, "seq27 standalone snapshot references 44-char SHA-256 blob key")
    checkEq(liveSnapJson.contains("content://media"), false, "seq27 standalone snapshot never inserts raw content:// URI text")

    // 2) Production SQLite workspace mode (`ws-share-27`):
    //    - Must commit strictly to SQLite target doc (`share-doc-...` or explicit `doc-target-b`) WITHOUT
    //      modifying open writable document A (`snapOpenDocABefore`) or being blocked by an unrelated read-only page.
    val boot27 = AndroidBootstrapCoordinator(
      handleProvider = { seq27Handle },
      filesDirProvider = { seq27Dir.absolutePath },
    )
    val out27 = boot27.completeWithProbePayload(
      """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"ws-share-27\"]"}}""",
    )
    val wsKey27 = out27.connectedWorkspaceKeys.single()
    val snapOpenDocABefore = NativeBridge.nativeGetActivePageSnapshotJson(seq27Handle) ?: ""

    // Now that SQLite workspace `wsKey27` is mounted (`out27.isComplete == true`), `resolveDrainTarget`
    // maps to `DurableWorkspace(wsKey27)`, committing `disk-batch-1` into SQLite `share_ingest_receipts`
    // and ONLY THEN removing the disk files!
    checkEq(
      ShareIntentBridge.resolveDrainTarget(true, out27),
      ShareIntentBridge.ShareDrainTarget.DurableWorkspace(wsKey27),
      "seq27 resolveDrainTarget(out27) == DurableWorkspace(wsKey27)",
    )
    val diskMountedCommitted = shareBridge.drainDiskInbox(
      inbox = diskInbox,
      drainTargetProvider = { ShareIntentBridge.resolveDrainTarget(true, out27) },
      isReady = { true },
      ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, wsKey27, "", 1_795_900_000_500L) },
    )
    checkEq(diskMountedCommitted, 2, "seq27 mounted SQLite workspace commits retained disk-batch-1 (URL + PDF)")
    checkEq(
      NativeBridge.nativeShareIsDurablyCommitted(seq27Handle, wsKey27, "disk-batch-1-0") &&
        NativeBridge.nativeShareIsDurablyCommitted(seq27Handle, wsKey27, "disk-batch-1-pdf-0"),
      true,
      "seq27 nativeShareIsDurablyCommitted confirms SQLite share_ingest_receipts rows",
    )
    checkEq(
      diskInbox.listPendingBatches().isEmpty(),
      true,
      "seq27 disk inbox manifest & attachments deleted ONLY after durable SQLite receipt",
    )

    // Partial failure stats for ACTION_SEND_MULTIPLE (1 valid image + 1 unreadable URI).
    val partialRes = diskInbox.writeBatchWithStats(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/png",
      subject = "Partial Batch",
      text = null,
      streamUris = listOf("content://media/1", "content://media/unreadable"),
      streamBytes = mapOf("content://media/1" to png1x1),
      batchId = "partial-batch",
      createdAtMs = 1_795_900_000_600L,
    )
    checkEq(
      partialRes.batch != null && partialRes.batch.items.size == 1 && partialRes.skippedCount == 1,
      true,
      "seq27 ACTION_SEND_MULTIPLE partial failure reports 1 persisted + 1 skipped (for Toast)",
    )
    diskInbox.removeCommittedBatch(partialRes.batch!!)

    // Writer cap at MAX_BATCH_ITEMS (256): 260 valid images -> 256 persisted + 4 skipped, readable back cleanly.
    val capUris = (0 until 260).map { "content://media/cap/$it.png" }
    val capBytes = capUris.associateWith { png1x1 }
    val capRes = diskInbox.writeBatchWithStats(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/png",
      subject = "Cap 256 Batch",
      text = null,
      streamUris = capUris,
      streamBytes = capBytes,
      batchId = "cap-256-batch",
      createdAtMs = 1_795_900_000_650L,
    )
    checkEq(
      capRes.batch != null && capRes.batch.items.size == 256 && capRes.skippedCount == 4,
      true,
      "seq27 writer enforces MAX_BATCH_ITEMS=256 and reports 4 skipped items",
    )
    val decodedCap = diskInbox.listPendingBatches()
    checkEq(
      decodedCap.size == 1 && decodedCap.single().items.size == 256,
      true,
      "seq27 reader decodes full 256-item capped batch without rejection",
    )
    diskInbox.removeCommittedBatch(decodedCap.single())

    // Corrupt or >256 .manifest handling must quarantine BOTH `.manifest` and matching `<batchId>-att-*.bin` into invalid/ (never silently deleting attachments).
    val orphanManifest = java.io.File(diskInboxDir, "corrupt-orphan.manifest")
    val orphanAtt = java.io.File(diskInboxDir, "corrupt-orphan-att-0.bin")
    orphanManifest.writeBytes(byteArrayOf(0x00, 0x01, 0x02))
    orphanAtt.writeBytes(png1x1)
    val overcapManifest = java.io.File(diskInboxDir, "overcap-257.manifest")
    val overcapAtt = java.io.File(diskInboxDir, "overcap-257-att-0.bin")
    java.io.DataOutputStream(java.io.FileOutputStream(overcapManifest)).use { out ->
      out.writeInt(0x41465348) // "AFSH"
      out.writeInt(1)
      out.writeUTF("overcap-257")
      out.writeLong(1_795_900_000_680L)
      out.writeInt(257)
    }
    overcapAtt.writeBytes(png1x1)
    checkEq(diskInbox.listPendingBatches().isEmpty(), true, "seq27 corrupt and >256 manifests excluded from pending list")
    checkEq(
      !orphanManifest.exists() && !orphanAtt.exists() &&
        java.io.File(diskInbox.invalidDir, "corrupt-orphan.manifest").isFile &&
        java.io.File(diskInbox.invalidDir, "corrupt-orphan-att-0.bin").isFile &&
        java.io.File(diskInbox.invalidDir, "overcap-257.manifest").isFile &&
        java.io.File(diskInbox.invalidDir, "overcap-257-att-0.bin").isFile,
      true,
      "seq27 corrupt and >256 manifests + attachments quarantined into share-inbox/invalid/",
    )

    // Missing attachment file referenced by a valid manifest must be quarantined into invalid/ (never treated as committed).
    val missingAttBatch = diskInbox.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "image/png",
      subject = "Missing Att",
      text = null,
      streamUris = listOf("content://media/1"),
      streamBytes = mapOf("content://media/1" to png1x1),
      batchId = "missing-att-batch",
      createdAtMs = 1_795_900_000_700L,
    )!!
    java.io.File(diskInboxDir, missingAttBatch.items.single().attachmentFileName!!).delete()
    val quarantinedIds = mutableListOf<String>()
    shareBridge.drainDiskInbox(
      inbox = diskInbox,
      drainTargetProvider = { ShareIntentBridge.ShareDrainTarget.DurableWorkspace(wsKey27) },
      isReady = { true },
      ingestNative = { NativeBridge.nativeIngestSharedItems(seq27Handle, wsKey27, "", 1_795_900_000_750L) },
      onBatchQuarantined = { quarantinedIds.add(it) },
    )
    checkEq(quarantinedIds, listOf("missing-att-batch"), "seq27 missing attachment triggers quarantine callback")
    checkEq(
      java.io.File(diskInbox.invalidDir, "missing-att-batch.manifest").isFile &&
        diskInbox.listPendingBatches().isEmpty(),
      true,
      "seq27 missing attachment batch moved into share-inbox/invalid/",
    )

    // Repeated failed ingest attempts (>= 3) quarantine the batch into invalid/ instead of looping infinitely.
    val retryFailBatch = diskInbox.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "Failing Ingest",
      text = "https://affine.pro/will-fail-3x",
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      batchId = "retry-fail-batch",
      createdAtMs = 1_795_900_000_800L,
    )!!
    quarantinedIds.clear()
    repeat(ShareDiskInbox.MAX_INGEST_ATTEMPTS) {
      shareBridge.drainDiskInbox(
        inbox = diskInbox,
        drainTargetProvider = { ShareIntentBridge.ShareDrainTarget.DurableWorkspace(wsKey27) },
        isReady = { true },
        ingestNative = { 0 }, // Simulate failed ingest with no SQLite commit
        onBatchQuarantined = { quarantinedIds.add(it) },
      )
    }
    checkEq(quarantinedIds, listOf(retryFailBatch.batchId), "seq27 3 failed attempts quarantine batch into invalid/")
    checkEq(
      java.io.File(diskInbox.invalidDir, "${retryFailBatch.batchId}.manifest").isFile &&
        diskInbox.listPendingBatches().isEmpty(),
      true,
      "seq27 quarantined retry-fail batch resides in invalid/ with clean inbox",
    )
    // Clear any unconsumed item from simulated 0-return ingest so subsequent checks start clean.
    NativeBridge.nativeShareDrainJson(seq27Handle)

    checkEq(
      shareBridge.enqueueParsedPayloads(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "SQLite Share",
        text = "https://affine.pro/sqlite-only",
        streamUris = listOf("content://media/external/images/media/42"),
        streamBytes = streamBytes,
        idPrefix = "sql-send",
      ),
      2,
      "seq27 enqueue SQLite default-route share",
    )
    val sqlDefaultIngested = NativeBridge.nativeIngestSharedItems(seq27Handle, wsKey27, "", 1_795_900_001_000L)
    checkEq(sqlDefaultIngested, 2, "seq27 SQLite default-route commits both items")
    checkEq(
      NativeBridge.nativeGetActivePageSnapshotJson(seq27Handle),
      snapOpenDocABefore,
      "seq27 default SQLite route NEVER double-writes into open writable document A",
    )

    checkEq(
      shareBridge.enqueueParsedPayloads(
        action = "android.intent.action.SEND",
        mimeType = "text/plain",
        subject = "Target B",
        text = "https://affine.pro/only-in-doc-b",
        streamUris = emptyList(),
        idPrefix = "sql-doc-b",
      ),
      1,
      "seq27 enqueue explicit target doc B share",
    )
    checkEq(
      NativeBridge.nativeIngestSharedItems(seq27Handle, wsKey27, "doc-target-b", 1_795_900_002_000L),
      1,
      "seq27 explicit target doc B committed",
    )
    checkEq(
      NativeBridge.nativeGetActivePageSnapshotJson(seq27Handle),
      snapOpenDocABefore,
      "seq27 explicit target doc B leaves open writable document A 100% unchanged",
    )
    checkEq(ime27.selectionStart(), 6, "seq27 open document A selectionStart [6, 12) untouched")
    checkEq(ime27.selectionEnd(), 12, "seq27 open document A selectionEnd [6, 12) untouched")

    // 3) Interleaved consecutive ACTION_SEND image intents (`interleave-a` in flight when `interleave-b` arrives):
    //    Both must resolve, commit, and survive workspace reopen with exact count == 1 each.
    var capturedResolveA: ((Map<String, ByteArray>) -> Unit)? = null
    var capturedResolveB: ((Map<String, ByteArray>) -> Unit)? = null
    val runInterleavedDrain = {
      shareBridge.drainStagedQueue(
        isReady = { true },
        resolveStreamAsync = { desc, onResolved ->
          if (desc.idPrefix == "interleave-a") {
            capturedResolveA = onResolved
          } else {
            capturedResolveB = onResolved
          }
        },
        ingestNative = {
          NativeBridge.nativeIngestSharedItems(seq27Handle, wsKey27, "", 1_795_900_005_000L)
        },
      )
    }
    shareBridge.stageDescriptor(
      ShareIntentBridge.PendingShareDescriptor(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "Interleave A",
        text = null,
        streamUris = listOf("content://media/1"),
        rawUris = emptyList(),
        idPrefix = "interleave-a",
      ),
    )
    runInterleavedDrain()
    checkEq(shareBridge.isResolveInFlight(), true, "seq27 interleave-a stream read is in flight")
    checkEq(capturedResolveA != null, true, "seq27 interleave-a resolver captured")

    // Arrive via onNewIntent while interleave-a is still reading bytes on background thread!
    shareBridge.stageDescriptor(
      ShareIntentBridge.PendingShareDescriptor(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "Interleave B",
        text = null,
        streamUris = listOf("content://media/2"),
        rawUris = emptyList(),
        idPrefix = "interleave-b",
      ),
    )
    runInterleavedDrain()
    checkEq(shareBridge.stagedIntentCount(), 1, "seq27 interleave-b queued without overwriting interleave-a")
    checkEq(capturedResolveB == null, true, "seq27 interleave-b waits until interleave-a finishes")

    capturedResolveA!!.invoke(streamBytes)
    checkEq(capturedResolveB != null, true, "seq27 completing interleave-a automatically launches interleave-b")
    capturedResolveB!!.invoke(streamBytes)
    checkEq(shareBridge.isResolveInFlight(), false, "seq27 interleaved queue fully idle after both complete")
    checkEq(shareBridge.stagedIntentCount(), 0, "seq27 zero staged intents left")
    checkEq(shareBridge.pendingCount(), 0, "seq27 zero native share_queue items left")

    // Close and reopen SQLite workspace: verify all SQLite docs (`sql-send`, `doc-target-b`, `interleave-a`, `interleave-b`) & SHA-256 blob!
    checkEq(NativeBridge.nativeStorageClose(seq27Handle, wsKey27), true, "seq27 close SQLite workspace")
    val reopenedKey27 = NativeBridge.nativeConnectWorkspace(seq27Handle, seq27Dir.absolutePath, "local", "ws-share-27")
    checkEq(reopenedKey27, wsKey27, "seq27 reopen SQLite workspace")
    checkEq(
      !NativeBridge.nativeStorageGetDocB64(seq27Handle, wsKey27, "share-doc-sql-send-0").isNullOrEmpty(),
      true,
      "seq27 SQLite persisted share-doc-sql-send-0 across reopen",
    )
    checkEq(
      !NativeBridge.nativeStorageGetDocB64(seq27Handle, wsKey27, "doc-target-b").isNullOrEmpty(),
      true,
      "seq27 SQLite persisted explicit doc-target-b across reopen",
    )
    checkEq(
      !NativeBridge.nativeStorageGetDocB64(seq27Handle, wsKey27, "share-doc-interleave-a-img-0").isNullOrEmpty(),
      true,
      "seq27 SQLite persisted interleaved intent A across reopen",
    )
    checkEq(
      !NativeBridge.nativeStorageGetDocB64(seq27Handle, wsKey27, "share-doc-interleave-b-img-0").isNullOrEmpty(),
      true,
      "seq27 SQLite persisted interleaved intent B across reopen",
    )
    val persistedBlobB64 = NativeBridge.nativeStorageGetBlobB64(seq27Handle, wsKey27, expectedBlobKey)
    checkEq(
      persistedBlobB64,
      java.util.Base64.getEncoder().encodeToString(png1x1),
      "seq27 SQLite persisted exact SHA-256 image bytes in blobs table across reopen",
    )

    val dupEnqueued = shareBridge.enqueueParsedPayloads(
      action = "android.intent.action.SEND",
      mimeType = "image/png",
      subject = "SQLite Share",
      text = "https://affine.pro/sqlite-only",
      streamUris = listOf("content://media/external/images/media/42"),
      streamBytes = streamBytes,
      idPrefix = "sql-send",
    )
    checkEq(dupEnqueued, 0, "seq27 duplicate share IDs rejected idempotently after ingest")
  } finally {
    NativeBridge.nativeDestroyHost(seq27Handle)
    seq27Dir.deleteRecursively()
  }

  // Sequence 28: 0.27.5 https://localhost same-signature upgrade + rollback writeback drill.
  val seq28Handle = NativeBridge.nativeCreateHost()
  val seq28Dir = java.nio.file.Files.createTempDirectory("affine-0275-drill-").toFile()
  try {
    val probePayload = """
      {
        "origin": "https://localhost",
        "length": 4,
        "keys": ["affine-local-workspace", "theme", "last_workspace_id", "capacitor_noise"],
        "entries": {
          "affine-local-workspace": "[\"ws-0275-a\"]",
          "theme": "dark",
          "last_workspace_id": "ws-0275-a"
        }
      }
    """.trimIndent()
    val coordinator28 = AndroidBootstrapCoordinator(
      handleProvider = { seq28Handle },
      filesDirProvider = { seq28Dir.absolutePath },
    )
    val outcome = coordinator28.completeWithProbePayload(probePayload)
    checkEq(outcome.imported, true, "seq28 0.27.5 probe imported")
    checkEq(outcome.connectedWorkspaceKeys.size, 1, "seq28 allowlisted ws-0275-a mounted in place")
    val writebackJson = NativeBridge.nativePlanLegacyLocalStorageWriteBack(seq28Handle) ?: ""
    checkEq(writebackJson.contains("ws-0275-a"), true, "seq28 rollback writeback preserves ws-0275-a")
    checkEq(writebackJson.contains("capacitor_noise"), false, "seq28 rollback writeback never deletes noise key")
  } finally {
    NativeBridge.nativeDestroyHost(seq28Handle)
    seq28Dir.deleteRecursively()
  }

  // Sequence 29: Readonly page and incomplete runNative timeout never burn inbox attempts.
  val seq29Handle = NativeBridge.nativeCreateHost()
  val seq29Dir = java.nio.file.Files.createTempDirectory("affine-share-guard-").toFile()
  try {
    NativeBridge.nativeLoadShowcaseDocument(seq29Handle)
    val inbox29Dir = java.io.File(seq29Dir, ShareDiskInbox.DEFAULT_DIR_NAME)
    val inbox29 = ShareDiskInbox(inbox29Dir)
    val bridge29 = ShareIntentBridge { seq29Handle }
    val batch29 = inbox29.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "Guard Test",
      text = "Should wait while readonly or timed out",
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      batchId = "seq29-batch-1",
    )
    checkEq(batch29 != null, true, "seq29 persisted disk inbox batch")
    val attemptsFile29 = java.io.File(inbox29Dir, "seq29-batch-1.attempts")

    // 1. Readonly page must skip drain without incrementing attempts or quarantining.
    NativeBridge.nativeSetPageReadonly(seq29Handle, true)
    checkEq(NativeBridge.nativeIsPageReadonly(seq29Handle), true, "seq29 page is readonly")
    var quarantined29 = 0
    val drainedReadonly = bridge29.drainDiskInbox(
      inbox = inbox29,
      drainTargetProvider = { ShareIntentBridge.ShareDrainTarget.DurableWorkspace("ws-guard") },
      isReady = { true },
      ingestNative = { 0 },
      onBatchQuarantined = { quarantined29 += 1 },
    )
    checkEq(drainedReadonly, 0, "seq29 readonly page skips share ingest")
    checkEq(quarantined29, 0, "seq29 readonly page does not quarantine batch")
    checkEq(attemptsFile29.exists(), false, "seq29 readonly page keeps attempts == 0")
    checkEq(inbox29.listPendingBatches().size, 1, "seq29 readonly page retains pending batch")

    // 2. Timed-out / aborted runNative (returns before block finishes) must not burn attempts.
    NativeBridge.nativeSetPageReadonly(seq29Handle, false)
    checkEq(NativeBridge.nativeIsPageReadonly(seq29Handle), false, "seq29 page restored writable")
    val drainedTimeout = bridge29.drainDiskInbox(
      inbox = inbox29,
      drainTargetProvider = { ShareIntentBridge.ShareDrainTarget.DurableWorkspace("ws-guard") },
      isReady = { true },
      ingestNative = { 0 },
      onBatchQuarantined = { quarantined29 += 1 },
      runNative = { _ -> /* simulate 5s CountDownLatch timeout before main-thread completion */ },
    )
    checkEq(drainedTimeout, 0, "seq29 timed-out runNative returns 0")
    checkEq(quarantined29, 0, "seq29 timed-out runNative does not quarantine batch")
    checkEq(attemptsFile29.exists(), false, "seq29 timed-out runNative keeps attempts == 0")
    checkEq(inbox29.listPendingBatches().size, 1, "seq29 timed-out runNative retains pending batch")

    // 3. ShareDiskInbox enforces MAX_PENDING_BATCHES cap against unbounded disk growth.
    val capInbox = ShareDiskInbox(java.io.File(seq29Dir, "cap-inbox"))
    for (i in 0 until ShareDiskInbox.MAX_PENDING_BATCHES) {
      val b = capInbox.writeBatch(
        action = "android.intent.action.SEND",
        mimeType = "text/plain",
        subject = "Cap $i",
        text = "item $i",
        streamUris = emptyList(),
        streamBytes = emptyMap(),
        batchId = "cap-batch-$i",
      )
      checkEq(b != null, true, "seq29 cap batch $i accepted")
    }
    val overflow = capInbox.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "Overflow",
      text = "overflow",
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      batchId = "cap-batch-overflow",
    )
    checkEq(overflow == null, true, "seq29 inbox rejects batch beyond MAX_PENDING_BATCHES")
  } finally {
    NativeBridge.nativeDestroyHost(seq29Handle)
    seq29Dir.deleteRecursively()
  }

  // Sequence 30: Exact UTF-8 manifest byte accounting (3-byte CJK near 128 MiB cap) + bounded invalid/ quarantine.
  val seq30Dir = java.nio.file.Files.createTempDirectory("affine-share-utf8-cap-").toFile()
  try {
    val inbox30Dir = java.io.File(seq30Dir, ShareDiskInbox.DEFAULT_DIR_NAME)
    val inbox30 = ShareDiskInbox(inbox30Dir)
    inbox30Dir.mkdirs()

    // Seed a valid manifested pending batch occupying MAX_TOTAL_INBOX_BYTES - 24 KiB so remaining budget is 24 KiB.
    val prefillBatch = inbox30.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Prefill",
      text = null,
      streamUris = listOf("content://provider/prefill.pdf"),
      streamBytes = mapOf("content://provider/prefill.pdf" to byteArrayOf(0x25, 0x50, 0x44, 0x46)),
      batchId = "prefill",
    )!!
    val prefillManifest = java.io.File(inbox30Dir, "prefill.manifest")
    val prefillFile = java.io.File(inbox30Dir, "prefill-att-0.bin")
    java.io.RandomAccessFile(prefillFile, "rw").use { raf ->
      raf.setLength(ShareDiskInbox.MAX_TOTAL_INBOX_BYTES - 24L * 1024L - prefillManifest.length())
    }

    // 10_000 CJK chars = 10_000 UTF-16 code units (< 24 KiB if miscounted by String.length),
    // but 30_000 UTF-8 bytes (> 24 KiB remaining budget) -> MUST be rejected while prefill stays intact!
    val cjkOverflow = "中".repeat(10_000)
    val rejectedCjk = inbox30.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "CJK Cap Check",
      text = cjkOverflow,
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      batchId = "seq30-cjk-overflow",
    )
    checkEq(
      rejectedCjk,
      null,
      "seq30 multi-byte UTF-8 CJK manifest exceeding 128 MiB cap is rejected before write",
    )
    checkEq(
      prefillManifest.isFile && prefillFile.isFile,
      true,
      "seq30 manifested pending batch stays intact under quota rejection",
    )
    checkEq(
      inbox30Dir.walkTopDown().filter { it.isFile }.sumOf { it.length() } <= ShareDiskInbox.MAX_TOTAL_INBOX_BYTES,
      true,
      "seq30 total recursive inbox bytes stay <= MAX_TOTAL_INBOX_BYTES",
    )

    // Remove prefill batch and verify >64 KiB CJK plain text (25_000 chars = 75_000 UTF-8 bytes) round-trips cleanly!
    inbox30.removeCommittedBatch(prefillBatch)
    val cjkLarge = "测".repeat(25_000)
    val largeAccepted = inbox30.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "text/plain",
      subject = "Large CJK",
      text = cjkLarge,
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      batchId = "seq30-cjk-large",
    )
    checkEq(largeAccepted != null, true, "seq30 >64 KiB CJK share manifest accepted without UTFDataFormatException")
    val decoded30 = inbox30.listPendingBatches()
    checkEq(decoded30.size, 1, "seq30 decoded 1 pending batch")
    checkEq(decoded30[0].items[0].content, cjkLarge, "seq30 >64 KiB CJK text round-trips losslessly")

    // Quarantine files inside invalid/ count toward total inbox bytes and are bounded to 80 MiB
    // (>= 64 MiB single-attachment cap so >16 MiB quarantined batches survive intact without self-eviction).
    val invalidDir30 = inbox30.invalidDir
    invalidDir30.mkdirs()
    val largeFailedBatch = inbox30.writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Large Quarantined PDF",
      text = null,
      streamUris = listOf("content://provider/large.pdf"),
      streamBytes = mapOf("content://provider/large.pdf" to ByteArray(16) { 0x25 }),
      batchId = "seq30-large-quarantine",
    )!!
    java.io.RandomAccessFile(java.io.File(inbox30Dir, "seq30-large-quarantine-att-0.bin"), "rw").use {
      it.setLength(24L * 1024L * 1024L)
    }
    val pending30b = inbox30.listPendingBatches().first { it.batchId == largeFailedBatch.batchId }
    inbox30.quarantineBatch(pending30b)
    checkEq(
      java.io.File(invalidDir30, "seq30-large-quarantine.manifest").isFile &&
        java.io.File(invalidDir30, "seq30-large-quarantine-att-0.bin").isFile,
      true,
      "seq30 >16 MiB quarantined batch retains both manifest and attachment in invalid/",
    )

    val oldQuarantine = java.io.File(invalidDir30, "old-corrupt.bin")
    java.io.RandomAccessFile(oldQuarantine, "rw").use { it.setLength(50L * 1024L * 1024L) }
    oldQuarantine.setLastModified(1_000L)
    val newerQuarantine = java.io.File(invalidDir30, "newer-corrupt.bin")
    java.io.RandomAccessFile(newerQuarantine, "rw").use { it.setLength(20L * 1024L * 1024L) }
    newerQuarantine.setLastModified(2_000L)
    java.io.File(invalidDir30, "seq30-large-quarantine.manifest").setLastModified(3_000L)
    java.io.File(invalidDir30, "seq30-large-quarantine-att-0.bin").setLastModified(3_000L)
    inbox30.quarantineBatch(decoded30[0])
    val invalidBytesAfter = invalidDir30.walkTopDown().filter { it.isFile }.sumOf { it.length() }
    checkEq(
      invalidBytesAfter <= ShareDiskInbox.MAX_INVALID_QUARANTINE_BYTES,
      true,
      "seq30 invalid/ quarantine directory pruned within MAX_INVALID_QUARANTINE_BYTES",
    )
    checkEq(oldQuarantine.exists(), false, "seq30 oldest quarantined file pruned first")
  } finally {
    seq30Dir.deleteRecursively()
  }

  // Sequence 31: Concurrent ShareDiskInbox instances racing on MAX_PENDING_BATCHES (64th slot)
  // and MAX_TOTAL_INBOX_BYTES (128 MiB budget) must strictly serialize and accept only 1 winner.
  val seq31Dir = java.nio.file.Files.createTempDirectory("affine-share-inbox-seq31-").toFile()
  try {
    // Part A: Race two separate ShareDiskInbox instances for the 64th pending batch slot.
    val batchRaceDir = java.io.File(seq31Dir, "batch-cap-race")
    val seedInbox = ShareDiskInbox(batchRaceDir)
    for (i in 1 until ShareDiskInbox.MAX_PENDING_BATCHES) {
      val seeded = seedInbox.writeBatch(
        action = "android.intent.action.SEND",
        mimeType = "text/plain",
        subject = "Seed $i",
        text = "seed-$i",
        streamUris = emptyList(),
        streamBytes = emptyMap(),
        batchId = "seed-$i",
        createdAtMs = i.toLong(),
      )
      checkEq(seeded != null, true, "seq31 seeded batch $i accepted")
    }
    checkEq(
      seedInbox.listPendingBatches().size,
      ShareDiskInbox.MAX_PENDING_BATCHES - 1,
      "seq31 63 pending batches ready before final-slot race",
    )

    repeat(16) { round ->
      val readyLatch = java.util.concurrent.CountDownLatch(2)
      val goLatch = java.util.concurrent.CountDownLatch(1)
      val results = java.util.concurrent.ConcurrentLinkedQueue<Boolean>()
      val t1 = Thread {
        val writerA = ShareDiskInbox(batchRaceDir)
        readyLatch.countDown()
        goLatch.await()
        val res = writerA.writeBatch(
          action = "android.intent.action.SEND",
          mimeType = "text/plain",
          subject = "Contender A $round",
          text = "payload-a-$round",
          streamUris = emptyList(),
          streamBytes = emptyMap(),
          batchId = "race-$round-a",
          createdAtMs = 10_000L + round,
        )
        results.add(res != null)
      }
      val t2 = Thread {
        val writerB = ShareDiskInbox(batchRaceDir)
        readyLatch.countDown()
        goLatch.await()
        val res = writerB.writeBatch(
          action = "android.intent.action.SEND",
          mimeType = "text/plain",
          subject = "Contender B $round",
          text = "payload-b-$round",
          streamUris = emptyList(),
          streamBytes = emptyMap(),
          batchId = "race-$round-b",
          createdAtMs = 10_000L + round,
        )
        results.add(res != null)
      }
      t1.start()
      t2.start()
      readyLatch.await()
      goLatch.countDown()
      t1.join()
      t2.join()

      val acceptedCount = results.count { it }
      checkEq(acceptedCount, 1, "seq31 round $round exactly 1 contender wins the 64th slot")
      val pendingNow = seedInbox.listPendingBatches()
      checkEq(
        pendingNow.size,
        ShareDiskInbox.MAX_PENDING_BATCHES,
        "seq31 round $round pending count never exceeds MAX_PENDING_BATCHES",
      )
      val winner = pendingNow.first { it.batchId.startsWith("race-$round-") }
      seedInbox.removeCommittedBatch(winner)
    }

    // Part B: Race two separate ShareDiskInbox instances for the last ~64 KiB under MAX_TOTAL_INBOX_BYTES.
    val byteRaceDir = java.io.File(seq31Dir, "byte-cap-race")
    byteRaceDir.mkdirs()
    ShareDiskInbox(byteRaceDir).writeBatch(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Prefill Race",
      text = null,
      streamUris = listOf("content://provider/prefill-race.pdf"),
      streamBytes = mapOf("content://provider/prefill-race.pdf" to byteArrayOf(0x25, 0x50, 0x44, 0x46)),
      batchId = "prefill",
    )!!
    val prefillRaceManifest = java.io.File(byteRaceDir, "prefill.manifest")
    val prefill = java.io.File(byteRaceDir, "prefill-att-0.bin")
    java.io.RandomAccessFile(prefill, "rw").use { raf ->
      raf.setLength(ShareDiskInbox.MAX_TOTAL_INBOX_BYTES - 64L * 1024L - prefillRaceManifest.length())
    }
    val payload40k = ByteArray(40 * 1024) { (it and 0xFF).toByte() }
    val readyBytes = java.util.concurrent.CountDownLatch(2)
    val goBytes = java.util.concurrent.CountDownLatch(1)
    val byteResults = java.util.concurrent.ConcurrentLinkedQueue<Boolean>()
    val b1 = Thread {
      val writerA = ShareDiskInbox(byteRaceDir)
      readyBytes.countDown()
      goBytes.await()
      val res = writerA.writeBatch(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "Byte Race A",
        text = null,
        streamUris = listOf("content://provider/a.png"),
        streamBytes = mapOf("content://provider/a.png" to payload40k),
        batchId = "byte-race-a",
      )
      byteResults.add(res != null)
    }
    val b2 = Thread {
      val writerB = ShareDiskInbox(byteRaceDir)
      readyBytes.countDown()
      goBytes.await()
      val res = writerB.writeBatch(
        action = "android.intent.action.SEND",
        mimeType = "image/png",
        subject = "Byte Race B",
        text = null,
        streamUris = listOf("content://provider/b.png"),
        streamBytes = mapOf("content://provider/b.png" to payload40k),
        batchId = "byte-race-b",
      )
      byteResults.add(res != null)
    }
    b1.start()
    b2.start()
    readyBytes.await()
    goBytes.countDown()
    b1.join()
    b2.join()

    checkEq(byteResults.count { it }, 1, "seq31 concurrent 40 KiB attachments accept strictly 1 under 64 KiB budget")
    val finalBytes = byteRaceDir.walkTopDown().filter { it.isFile }.sumOf { it.length() }
    checkEq(
      finalBytes <= ShareDiskInbox.MAX_TOTAL_INBOX_BYTES,
      true,
      "seq31 concurrent total recursive inbox bytes never exceed MAX_TOTAL_INBOX_BYTES",
    )
  } finally {
    seq31Dir.deleteRecursively()
  }

  // Sequence 32: Lock-free hasPendingManifests(), stale unmanifested orphan sweep before 128 MiB
  // quota accounting, and explicit ShareRejectReason Toast classification.
  val seq32Dir = java.nio.file.Files.createTempDirectory("affine-share-inbox-seq32-").toFile()
  try {
    val inbox32Dir = java.io.File(seq32Dir, ShareDiskInbox.DEFAULT_DIR_NAME)
    val inbox32 = ShareDiskInbox(inbox32Dir)
    inbox32Dir.mkdirs()
    checkEq(inbox32.hasPendingManifests(), false, "seq32 empty inbox hasPendingManifests is false")

    // Leave 100 MiB crashed attachment + .tmp residue without a .manifest (older than grace window).
    val staleOrphanBin = java.io.File(inbox32Dir, "crashed-batch-att-0.bin")
    java.io.RandomAccessFile(staleOrphanBin, "rw").use { raf ->
      raf.setLength(100L * 1024L * 1024L)
    }
    staleOrphanBin.setLastModified(1_000L)
    val staleManifestTmp = java.io.File(inbox32Dir, "crashed-batch.manifest.tmp")
    staleManifestTmp.writeBytes(byteArrayOf(1, 2, 3, 4))
    staleManifestTmp.setLastModified(1_000L)

    // A new 40 MiB PDF share would exceed 128 MiB if the 100 MiB orphan were not swept first.
    val pdf40m = ByteArray(40 * 1024 * 1024)
    pdf40m[0] = 0x25 // '%'
    pdf40m[1] = 0x50 // 'P'
    pdf40m[2] = 0x44 // 'D'
    pdf40m[3] = 0x46 // 'F'
    val recoveredWrite = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Recovered Share",
      text = null,
      streamUris = listOf("content://provider/spec.pdf"),
      streamBytes = mapOf("content://provider/spec.pdf" to pdf40m),
      batchId = "seq32-recovered",
      createdAtMs = 120_000L,
    )
    checkEq(recoveredWrite.batch != null, true, "seq32 stale 100 MiB orphan swept before 128 MiB quota check")
    checkEq(
      recoveredWrite.rejectReason,
      ShareDiskInbox.ShareRejectReason.NONE,
      "seq32 accepted batch reports ShareRejectReason.NONE",
    )
    checkEq(staleOrphanBin.exists(), false, "seq32 stale unmanifested -att-0.bin removed")
    checkEq(staleManifestTmp.exists(), false, "seq32 stale .manifest.tmp removed")
    checkEq(inbox32.hasPendingManifests(), true, "seq32 lock-free hasPendingManifests is true after commit")

    // Verify ShareRejectReason classification: unsupported MIME, oversize (>64 MiB), and quota exceeded (>128 MiB).
    val unsupportedRes = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/x-msdownload",
      subject = "Unsupported",
      text = null,
      streamUris = listOf("content://provider/app.exe"),
      streamBytes = mapOf("content://provider/app.exe" to byteArrayOf(1, 2, 3)),
      batchId = "seq32-unsupported",
      createdAtMs = 121_000L,
    )
    checkEq(unsupportedRes.batch, null, "seq32 unsupported payload rejected")
    checkEq(
      unsupportedRes.rejectReason,
      ShareDiskInbox.ShareRejectReason.UNSUPPORTED_PAYLOAD,
      "seq32 unsupported MIME classified as UNSUPPORTED_PAYLOAD",
    )

    val oversizeRes = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Oversize",
      text = null,
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      preOversizeCount = 1,
      batchId = "seq32-oversize",
      createdAtMs = 122_000L,
    )
    checkEq(oversizeRes.batch, null, "seq32 oversize payload rejected")
    checkEq(
      oversizeRes.rejectReason,
      ShareDiskInbox.ShareRejectReason.OVERSIZE_ITEM,
      "seq32 >64 MiB stream classified as OVERSIZE_ITEM",
    )

    // Fill another 60 MiB + 40 MiB -> second 60 MiB exceeds 128 MiB (40 + 60 + 60 > 128) -> QUOTA_EXCEEDED!
    val pdf60m = ByteArray(60 * 1024 * 1024)
    val secondAccepted = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Second PDF",
      text = null,
      streamUris = listOf("content://provider/second.pdf"),
      streamBytes = mapOf("content://provider/second.pdf" to pdf60m),
      batchId = "seq32-second",
      createdAtMs = 123_000L,
    )
    checkEq(secondAccepted.batch != null, true, "seq32 40 MiB + 60 MiB fits within 128 MiB inbox cap")
    val quotaRes = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Quota Overflow",
      text = null,
      streamUris = listOf("content://provider/third.pdf"),
      streamBytes = mapOf("content://provider/third.pdf" to pdf60m),
      batchId = "seq32-quota",
      createdAtMs = 124_000L,
    )
    checkEq(quotaRes.batch, null, "seq32 third 60 MiB batch rejected at 128 MiB cap")
    checkEq(
      quotaRes.rejectReason,
      ShareDiskInbox.ShareRejectReason.QUOTA_EXCEEDED,
      "seq32 128 MiB cap overflow classified as QUOTA_EXCEEDED",
    )
    // Fresh (<60s) crash orphan occupying 100 MiB with zero pending manifests must be reclaimed
    // immediately under quota pressure without waiting for ORPHAN_SWEEP_AGE_MS.
    val freshOrphanDir = java.io.File(seq32Dir, "fresh-orphan-inbox")
    val freshInbox = ShareDiskInbox(freshOrphanDir)
    freshOrphanDir.mkdirs()
    val freshOrphanBin = java.io.File(freshOrphanDir, "just-crashed-att-0.bin")
    java.io.RandomAccessFile(freshOrphanBin, "rw").use { raf ->
      raf.setLength(100L * 1024L * 1024L)
    }
    freshOrphanBin.setLastModified(125_000L)
    val freshRecovered = freshInbox.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Immediate Reclaim",
      text = null,
      streamUris = listOf("content://provider/fresh.pdf"),
      streamBytes = mapOf("content://provider/fresh.pdf" to pdf40m),
      batchId = "seq32-fresh-recovered",
      createdAtMs = 126_000L,
    )
    checkEq(freshRecovered.batch != null, true, "seq32 fresh <60s orphan reclaimed under quota pressure when no manifests pending")
    checkEq(freshOrphanBin.exists(), false, "seq32 fresh <60s orphan deleted during aggressive quota sweep")

    val unreadableRes = inbox32.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Unreadable",
      text = null,
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      preUnavailableCount = 1,
      batchId = "seq32-unreadable",
      createdAtMs = 126_500L,
    )
    checkEq(unreadableRes.batch, null, "seq32 unreadable stream rejected")
    checkEq(
      unreadableRes.rejectReason,
      ShareDiskInbox.ShareRejectReason.STREAM_UNREADABLE,
      "seq32 unreadable stream classified as STREAM_UNREADABLE",
    )
    checkEq(
      ShareReceiverActivity.toastMessageForFailure(ShareDiskInbox.ShareRejectReason.STREAM_UNREADABLE),
      "Unable to read shared content",
      "seq32 STREAM_UNREADABLE surfaces dedicated Toast copy",
    )
    checkEq(
      ShareReceiverActivity.toastMessageForFailure(
        ShareDiskInbox.ShareRejectReason.QUOTA_EXCEEDED,
        hasPendingManifests = false,
      ).contains("open AFFiNE"),
      false,
      "seq32 QUOTA_EXCEEDED without pending manifests does not tell user to open AFFiNE",
    )
    checkEq(
      ShareReceiverActivity.toastMessageForFailure(ShareDiskInbox.ShareRejectReason.QUOTA_EXCEEDED) !=
        ShareReceiverActivity.toastMessageForFailure(ShareDiskInbox.ShareRejectReason.OVERSIZE_ITEM),
      true,
      "seq32 ShareReceiverActivity surfaces distinct Toast copy for quota vs oversize",
    )

    // Mixed share (1 valid URI + 1 unreadable URI) must count skipped == 1 (never double-counted as 2),
    // AND aggressive quota sweep must still reclaim unmanifested <60s orphans even when a valid manifest exists.
    val mixedDir = java.io.File(seq32Dir, "mixed-skip-inbox")
    val mixedInbox = ShareDiskInbox(mixedDir)
    val smallPng = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47)
    val mixedFromReceiver = mixedInbox.writeBatchWithStats(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/*",
      subject = "Mixed Receiver",
      text = null,
      streamUris = listOf("content://provider/good.png"),
      streamBytes = mapOf("content://provider/good.png" to smallPng),
      preUnavailableCount = 1,
      batchId = "seq32-mixed-receiver",
      createdAtMs = 127_000L,
    )
    checkEq(mixedFromReceiver.batch?.items?.size, 1, "seq32 mixed receiver share imports 1 valid URI")
    checkEq(mixedFromReceiver.skippedCount, 1, "seq32 mixed receiver share counts 1 unreadable URI once")

    val mixedDirect = mixedInbox.writeBatchWithStats(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/*",
      subject = "Mixed Direct",
      text = null,
      streamUris = listOf("content://provider/good2.png", "content://provider/unreadable.png"),
      streamBytes = mapOf("content://provider/good2.png" to smallPng),
      batchId = "seq32-mixed-direct",
      createdAtMs = 127_500L,
    )
    checkEq(mixedDirect.batch?.items?.size, 1, "seq32 mixed direct share imports 1 valid URI")
    checkEq(mixedDirect.skippedCount, 1, "seq32 mixed direct share counts 1 unreadable URI in streamUris")

    val cappedOnly = mixedInbox.writeBatchWithStats(
      action = "android.intent.action.SEND_MULTIPLE",
      mimeType = "image/*",
      subject = "Capped Only",
      text = null,
      streamUris = emptyList(),
      streamBytes = emptyMap(),
      preCappedCount = 1,
      batchId = "seq32-capped-only",
      createdAtMs = 127_600L,
    )
    checkEq(
      cappedOnly.rejectReason,
      ShareDiskInbox.ShareRejectReason.BATCH_LIMIT_EXCEEDED,
      "seq32 excess >MAX_BATCH_ITEMS items classified as BATCH_LIMIT_EXCEEDED instead of STREAM_UNREADABLE",
    )

    // With 2 valid manifests now in mixedDir, add a 100 MiB <60s crash orphan and write a 40 MiB PDF:
    // orphan must be swept while the 2 valid manifests stay intact!
    val orphanAlongsideManifest = java.io.File(mixedDir, "crash-alongside-att-0.bin")
    java.io.RandomAccessFile(orphanAlongsideManifest, "rw").use { it.setLength(100L * 1024L * 1024L) }
    orphanAlongsideManifest.setLastModified(127_800L)
    val alongsideAccepted = mixedInbox.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "application/pdf",
      subject = "Alongside Valid",
      text = null,
      streamUris = listOf("content://provider/alongside.pdf"),
      streamBytes = mapOf("content://provider/alongside.pdf" to pdf40m),
      batchId = "seq32-alongside",
      createdAtMs = 128_000L,
    )
    checkEq(alongsideAccepted.batch != null, true, "seq32 fresh orphan swept even when valid manifests exist")
    checkEq(orphanAlongsideManifest.exists(), false, "seq32 unmanifested orphan deleted while valid manifests remain")
    checkEq(mixedInbox.listPendingBatches().size, 3, "seq32 all 3 valid manifested batches preserved")

    // Batch ID itself containing `-att-` must keep its manifested attachment intact during orphan sweep.
    val attInBatchId = mixedInbox.writeBatchWithStats(
      action = "android.intent.action.SEND",
      mimeType = "image/png",
      subject = "Dash Att Batch",
      text = null,
      streamUris = listOf("content://provider/dash.png"),
      streamBytes = mapOf("content://provider/dash.png" to smallPng),
      batchId = "seq32-note-att-valid",
      createdAtMs = 128_500L,
    )
    checkEq(attInBatchId.batch != null, true, "seq32 batchId containing -att- accepted")
    val keptBytes = mixedInbox.readAttachmentBytes(attInBatchId.batch!!.items.single())
    checkEq(keptBytes?.size, smallPng.size, "seq32 attachment for batchId containing -att- survives sweep")
    val afterSweep = mixedInbox.listPendingBatches(nowMs = 300_000L)
    checkEq(afterSweep.size, 4, "seq32 all 4 batches including -att- batchId survive 60s+ sweep")
    checkEq(
      mixedInbox.readAttachmentBytes(afterSweep.last().items.single())?.size,
      smallPng.size,
      "seq32 attachment bytes for -att- batchId still readable after 60s+ sweep",
    )

    // Quarantine eviction under quota pressure (scoped in `run` to avoid name collisions and let
    // large test buffers become eligible for GC immediately).
    run {
      // Case A: 80 MiB in invalid/ (oldest 50 MiB group + newer 30 MiB group) must yield to a
      // legitimate 60 MiB share by deleting only the oldest complete quarantine group.
      val qEvictDir = java.io.File(seq32Dir, "quarantine-evict")
      val qEvictInbox = ShareDiskInbox(qEvictDir)
      qEvictInbox.invalidDir.mkdirs()
      val oldQManifest = java.io.File(qEvictInbox.invalidDir, "q-old.manifest")
      val oldQAtt = java.io.File(qEvictInbox.invalidDir, "q-old-att-0.bin")
      oldQManifest.writeBytes(ByteArray(128) { 0x11.toByte() })
      java.io.RandomAccessFile(oldQAtt, "rw").use { it.setLength(50L * 1024L * 1024L - 128L) }
      oldQManifest.setLastModified(1_000L)
      oldQAtt.setLastModified(1_000L)
      val newQManifest = java.io.File(qEvictInbox.invalidDir, "q-new.manifest")
      val newQAtt = java.io.File(qEvictInbox.invalidDir, "q-new-att-0.bin")
      newQManifest.writeBytes(ByteArray(128) { 0x22.toByte() })
      java.io.RandomAccessFile(newQAtt, "rw").use { it.setLength(30L * 1024L * 1024L - 128L) }
      newQManifest.setLastModified(2_000L)
      newQAtt.setLastModified(2_000L)

      val qEvictPdf60m = ByteArray(60 * 1024 * 1024)
      qEvictPdf60m[0] = 0x25 // '%'
      qEvictPdf60m[1] = 0x50 // 'P'
      qEvictPdf60m[2] = 0x44 // 'D'
      qEvictPdf60m[3] = 0x46 // 'F'
      val admitted60m = qEvictInbox.writeBatchWithStats(
        action = "android.intent.action.SEND",
        mimeType = "application/pdf",
        subject = "Large Valid Share",
        text = null,
        streamUris = listOf("content://provider/large60.pdf"),
        streamBytes = mapOf("content://provider/large60.pdf" to qEvictPdf60m),
        batchId = "seq32-large-60m",
        createdAtMs = 301_000L,
      )
      checkEq(admitted60m.batch != null, true, "seq32 60 MiB valid share admitted after evicting oldest quarantine group")
      checkEq(admitted60m.rejectReason, ShareDiskInbox.ShareRejectReason.NONE, "seq32 60 MiB share rejectReason NONE")
      checkEq(oldQManifest.exists() || oldQAtt.exists(), false, "seq32 oldest complete quarantine group evicted")
      checkEq(newQManifest.isFile && newQAtt.isFile, true, "seq32 newer quarantine group preserved when oldest suffices")
      checkEq(
        qEvictDir.walkTopDown().filter { it.isFile }.sumOf { it.length() } <= ShareDiskInbox.MAX_TOTAL_INBOX_BYTES,
        true,
        "seq32 inbox total bytes remain <= 128 MiB after quarantine eviction",
      )

      // Case B: When valid pending batches (60 MiB + 20 MiB = 80 MiB) + 30 MiB quarantine cannot fit
      // an incoming 60 MiB batch even if all quarantine were evicted (80 + 60 > 128), reject with
      // QUOTA_EXCEEDED without deleting valid pending batches OR quarantine files.
      val qEvictValid20m = ByteArray(20 * 1024 * 1024)
      qEvictValid20m[0] = 0x25 // '%'
      qEvictValid20m[1] = 0x50 // 'P'
      qEvictValid20m[2] = 0x44 // 'D'
      qEvictValid20m[3] = 0x46 // 'F'
      val admitted20m = qEvictInbox.writeBatchWithStats(
        action = "android.intent.action.SEND",
        mimeType = "application/pdf",
        subject = "Second Valid Share",
        text = null,
        streamUris = listOf("content://provider/valid20.pdf"),
        streamBytes = mapOf("content://provider/valid20.pdf" to qEvictValid20m),
        batchId = "seq32-valid-20m",
        createdAtMs = 302_000L,
      )
      checkEq(admitted20m.batch != null, true, "seq32 second valid 20 MiB share fits under 128 MiB")

      val rejectedWhenInsufficient = qEvictInbox.writeBatchWithStats(
        action = "android.intent.action.SEND",
        mimeType = "application/pdf",
        subject = "Impossible 60 MiB",
        text = null,
        streamUris = listOf("content://provider/impossible60.pdf"),
        streamBytes = mapOf("content://provider/impossible60.pdf" to qEvictPdf60m),
        batchId = "seq32-impossible-60m",
        createdAtMs = 303_000L,
      )
      checkEq(rejectedWhenInsufficient.batch, null, "seq32 60 MiB share rejected when valid pending batches leave < 60 MiB")
      checkEq(
        rejectedWhenInsufficient.rejectReason,
        ShareDiskInbox.ShareRejectReason.QUOTA_EXCEEDED,
        "seq32 impossible share returns QUOTA_EXCEEDED",
      )
      checkEq(newQManifest.isFile && newQAtt.isFile, true, "seq32 quarantine untouched when eviction would not suffice")
      checkEq(qEvictInbox.listPendingBatches().size, 2, "seq32 valid pending batches never touched on quota rejection")
    }
  } finally {
    seq32Dir.deleteRecursively()
  }

  // 33. Mobile shell root: Home 4-TabBar -> Page InputConnection CJK -> back -> Search
  //     InputConnection -> back unwind -> SQLite flush and cold reopen.
  val shellBase = File(System.getProperty("java.io.tmpdir"), "affine-shell-${System.nanoTime()}")
  try {
    // The constructor of the SDK jar throws. Off Android the host only checks that the surface is
    // not null.
    val headlessSurface = Class.forName("sun.misc.Unsafe").run {
      val unsafe = getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
      getMethod("allocateInstance", Class::class.java)
        .invoke(unsafe, android.view.Surface::class.java) as android.view.Surface
    }
    fun openShell(): Long {
      val h = NativeBridge.nativeCreateShellHost("en-US", 1_764_000_000_000L, 480, false)
      checkEq(h != 0L, true, "seq33 nativeCreateShellHost returned non-zero handle")
      // A frame tick renders only on a configured surface. This one has the size and density that
      // the host starts with.
      NativeBridge.nativeOnSurfaceCreated(h, headlessSurface)
      NativeBridge.nativeOnSurfaceInsetsPx(h, 0, 0, 0, 0, 0, 2.625f)
      NativeBridge.nativeOnSurfaceChanged(h, 1, 1082, 2402)
      return h
    }
    fun shellNode(h: Long, prefix: String): List<Float>? {
      val json = NativeBridge.nativeShellAccessibilityJson(h)
        ?: throw AssertionError("seq33 shell must publish an accessibility tree")
      val num = "(-?[0-9.eE+-]+)"
      return Regex(
        "\"id\":\"(" + Regex.escape(prefix) + "[^\"]*)\".*?\"bounds\":\\{\"x\":$num,\"y\":$num,\"width\":$num,\"height\":$num\\}",
      ).findAll(json)
        .map { m -> m.groupValues.drop(2).map { it.toFloat() } }
        .filter { it[2] > 0f && it[3] > 0f }
        .minByOrNull { it[1] }
    }
    // Draws frames until `read` has a value. Workers read stored pages and commit edits, and
    // `nativeNextTimerDelayMs` runs their answers.
    fun <T : Any> waitFor(h: Long, frameNanos: Long, what: String, read: () -> T?): T {
      val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
      while (true) {
        read()?.let { return it }
        checkEq(System.nanoTime() < deadline, true, "seq33 $what in 10 s")
        NativeBridge.nativeNextTimerDelayMs(h)
        NativeBridge.nativeOnFrameTick(h, frameNanos)
        Thread.yield()
      }
    }
    fun shellTap(h: Long, id: Long, prefix: String) {
      val node = if (prefix.startsWith("mobile.page.block.")) {
        waitFor(h, id * 16_000_000L - 1L, "shell node $prefix must show") { shellNode(h, prefix) }
      } else {
        shellNode(h, prefix) ?: throw AssertionError("seq33 shell node $prefix must have bounds")
      }
      val x = node[0] + node[2] / 2f
      val y = node[1] + node[3] / 2f
      val tapStartMs = id * 1000L
      NativeBridge.nativeOnTouchEvent(h, id, 0, x, y, tapStartMs)
      NativeBridge.nativeOnTouchEvent(h, id, 2, x, y, tapStartMs + 16L)
      NativeBridge.nativeOnFrameTick(h, id * 16_000_000L)
    }

    val settingsShell = openShell()
    try {
      NativeBridge.nativeOnSurfaceInsetsPx(settingsShell, 36, 0, 24, 0, 0, 1f)
      NativeBridge.nativeOnSurfaceChanged(settingsShell, 1, 360, 640)
      NativeBridge.nativeOnFrameTick(settingsShell, 1L)
      shellTap(settingsShell, 7, "mobile.home.settings_btn")
      checkEq(NativeBridge.nativeShellRoute(settingsShell), 6, "seq33 Settings opens from Home")
      val terms = "mobile.settings.row.others_terms"
      val back = "mobile.settings.back_btn"
      fun nodes() = ShellAccessibilityNode.parse(NativeBridge.nativeShellAccessibilityJson(settingsShell) ?: "")
      fun scroll(delta: Float, frame: Long) {
        NativeBridge.nativeOnScrollWheel(settingsShell, 180f, 300f, 0f, delta)
        NativeBridge.nativeOnFrameTick(settingsShell, frame)
      }
      fun action(id: String, focus: Boolean) =
        NativeBridge.nativeShellPerformAccessibilityAction(settingsShell, id, focus)

      scroll(-2_000f, 128_000_000L)
      val cached = ShellAccessibilityViews()
      val bottom = nodes()
      checkEq(bottom.single { it.id == terms }.clickable, true, "seq33 Terms is clickable at the bottom")
      cached.update(bottom)
      val savedId = requireNotNull(cached.virtualId(terms))
      val focusAction = AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS
      val clearAction = AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS

      scroll(2_000f, 144_000_000L)
      checkEq(nodes().none { it.id == terms }, true, "seq33 fresh shell tree drops Terms at the top")
      checkEq(cached.node(savedId)?.id, terms, "seq33 Android still has the old Terms node")
      val staleFocus = cached.performFocusAction(savedId, focusAction) { action(it, true) != 0 }
      val staleClick = action(terms, false)
      checkEq(staleFocus to staleClick, false to 0, "seq33 stale Settings Focus/Activate are refused without fallback")
      checkEq(cached.focusedVirtualId, -1, "seq33 refused focus leaves Android focus clear")
      checkEq(NativeBridge.nativeTakePendingOpenUrl(settingsShell), null, "seq33 stale click queues no external link")
      for (id in listOf(back, "mobile.tab.home")) {
        checkEq(action(id, true) to action(id, false), -1 to -1, "seq33 host owns both actions for $id")
      }

      scroll(-2_000f, 160_000_000L)
      cached.update(nodes())
      checkEq(cached.virtualId(terms), savedId, "seq33 Terms retains its Android virtual ID")
      checkEq(cached.performFocusAction(savedId, focusAction) { action(it, true) != 0 },
        true, "seq33 freshly visible Terms takes focus")
      checkEq(cached.performFocusAction(savedId, clearAction) { error("Clear must stay in Android") },
        true, "seq33 freshly focused Terms clears in Android")
      checkEq(action(terms, false), 1, "seq33 visible Terms activates by ID")
      checkEq(NativeBridge.nativeTakePendingOpenUrl(settingsShell), "https://affine.pro/terms",
        "seq33 fresh link reaches the native queue")
    } finally {
      NativeBridge.nativeDestroyHost(settingsShell)
    }

    val emptyProbe = """{"origin":"https://localhost","length":0,"keys":[],"entries":{},"idbBlocked":true,"idbTouchCount":0}"""
    class ShellShares(val h: Long, val base: File) {
      val state = ShellBootstrapState(maxAutoRetries = 3)
      val inbox = ShareDiskInbox(File(base, ShareDiskInbox.DEFAULT_DIR_NAME))
      val bridge = ShareIntentBridge(handleProvider = { h })
      fun drain(): Int = bridge.drainDiskInbox(
        inbox = inbox,
        drainTargetProvider = { state.shareTarget(h, base.absolutePath, it.scope) },
        isReady = { state.shareOutcome != null },
        ingestNative = { target ->
          check(target is ShareIntentBridge.ShareDrainTarget.DurableWorkspace)
          NativeBridge.nativeIngestSharedItems(h, target.storageKey, "", 1_764_000_000_010L, target.scope)
        },
      )
      // The shell refuses a share while a commit or a page load runs. New work starts only in
      // `nativeNextTimerDelayMs` and in a frame, so none can start before the one `drain`.
      fun drainOne(what: String) {
        NativeBridge.nativeNextTimerDelayMs(h)
        NativeBridge.nativeOnFrameTick(h, 1L)
        waitFor(h, 1L, "the shell must be idle before $what") {
          true.takeIf { !ShellWork.nativeHasPendingWork(h) }
        }
        checkEq(drain(), 1, "seq33 $what")
      }
      fun stage(batchId: String, text: String) {
        AuthSessionStore(base.absolutePath).getOrCreateInstallationId()
        val batch = inbox.writeBatchWithStats(
          scope = checkNotNull(NativeBridge.nativeIncomingShareScope(base.absolutePath)),
          action = "android.intent.action.SEND", mimeType = "text/plain", subject = "Cold share",
          text = text, streamUris = emptyList(), streamBytes = emptyMap(), batchId = batchId,
        )
        checkEq(batch.batch?.items?.size, 1, "seq33 stage one share")
      }
      fun deliver(batchId: String) {
        val manifest = File(File(base, ShareDiskInbox.DEFAULT_DIR_NAME), "$batchId.manifest")
        val original = manifest.readBytes()
        val target = state.shareTarget(h, base.absolutePath, inbox.listPendingBatches().single().scope)
          as ShareIntentBridge.ShareDrainTarget.DurableWorkspace
        drainOne("ingest $batchId into SQLite")
        checkEq(NativeBridge.nativeShareIsDurablyCommitted(h, target.storageKey, "$batchId-0"), true, "seq33 receipt for $batchId")
        checkEq(inbox.hasPendingManifests(), false, "seq33 remove $batchId after the receipt")
        checkEq(NativeBridge.nativeSharePendingCount(h), 0, "seq33 no pending items after $batchId")
        manifest.writeBytes(original)
        checkEq(drain(), 0, "seq33 replay after commit does not write another page")
        checkEq(manifest.exists(), false, "seq33 replay confirms the receipt before removal")
      }
    }
    fun bootstrapShell(h: Long, base: File, shares: ShellShares? = null): String {
      base.mkdirs()
      NativeBridge.nativeShellMountWorkspaces(h, base.absolutePath, "[]", 1L)
      checkEq(NativeBridge.nativeShellMountWorkspaces(h, base.absolutePath, """["not-listed"]""", 2L), false,
        "seq33 unlisted mount rejected")
      val state = shares?.state ?: ShellBootstrapState(maxAutoRetries = 3)
      val run = state.begin(manual = true)!!
      if (shares != null) {
        checkEq(shares.drain(), 0, "seq33 no delivery before the probe")
        checkEq(shares.inbox.hasPendingManifests(), true, "seq33 keep the share on disk before mount")
        checkEq(NativeBridge.nativeSharePendingCount(h), 0, "seq33 do not queue a share for a future editor")
      }
      val coordinator = AndroidBootstrapCoordinator({ h }, { base.absolutePath })
      val outcome = coordinator.completeWithProbePayload(emptyProbe)
      checkEq(outcome.canCreateDefaultWorkspace, false, "seq33 no temporary share destination")
      val id = coordinator.releaseForShell(outcome).single()
      state.finish(run, outcome) {
        checkEq(state.shareTarget(h, base.absolutePath, shares?.inbox?.listPendingBatches()?.firstOrNull()?.scope),
          ShareIntentBridge.ShareDrainTarget.PendingBootstrap, "seq33 queue before mount")
        NativeBridge.nativeShellMountWorkspaces(h, base.absolutePath,
          AndroidBootstrapCoordinator.toJsonStringArray(listOf(id)), 1_764_000_000_000L)
      }
      checkEq(state.workspaceMounted, true, "seq33 shell mounts the registered database")
      return id
    }

    val shell = openShell()
    try {
      bootstrapShell(shell, File(shellBase, "ime"))
      val ic = AffineSurfaceView.createInputConnection({ shell })
      val ime = AffineImeController { shell }
      NativeBridge.nativeOnFrameTick(shell, 1L)
      checkEq(NativeBridge.nativeShellRoute(shell), 1, "seq33 shell launches on Home")
      val a11yNodes = ShellAccessibilityNode.parse(NativeBridge.nativeShellAccessibilityJson(shell) ?: "")
      val tabs = a11yNodes.filter { it.role == "tab" }
      checkEq(tabs.map { it.id }.toSet(), setOf("mobile.tab.home", "mobile.tab.explorer", "mobile.tab.journals"),
        "seq33 accessibility publishes the three navigation tabs")
      checkEq(a11yNodes.any { it.id == "mobile.tab.new_page" && it.role == "button" && it.clickable },
        true, "seq33 accessibility publishes the New Page button")
      checkEq(tabs.all { it.clickable && it.className == "android.widget.Button" }, true, "seq33 tabs are clickable buttons")
      checkEq(tabs.filter { it.selected }.map { it.id }, listOf("mobile.tab.home"),
        "seq33 preserves the active tab state from Rust")
      for ((rawChecked, checked) in listOf("true" to true, "false" to false, "null" to null)) {
        val node = ShellAccessibilityNode.parse(
          """{"nodes":{"cell":{"id":"cell","role":"document","name":"Done","state":{"disabled":false,"selected":false,"checked":$rawChecked},"bounds":{"x":1,"y":2,"width":3,"height":4}}}}""",
        ).single()
        checkEq(node.checked, checked, "seq33 preserves checkbox state $rawChecked")
        checkEq(node.selected, false, "seq33 leaves the cell unselected")
        checkEq(node.width, 3f, "seq33 reads cell geometry after its state")
      }
      checkEq(a11yNodes.any { it.id.startsWith("mobile.home.doc.") && it.clickable }, true, "seq33 document rows are clickable")
      val views = ShellAccessibilityViews()
      views.update(a11yNodes)
      val searchId = views.virtualId("mobile.home.quick_search")
        ?: throw AssertionError("seq33 Quick search must have a virtual view ID")
      checkEq(searchId > 0, true, "seq33 virtual view IDs are positive")
      checkEq(views.focus(searchId), true, "seq33 Quick search takes accessibility focus")
      checkEq(views.focusedVirtualId, searchId, "seq33 Quick search holds accessibility focus")
      checkEq(views.focus(searchId), false, "seq33 focusing the focused node is a no-op")
      checkEq(views.clearFocus(searchId), true, "seq33 Quick search clears accessibility focus")
      checkEq(views.focusedVirtualId, -1, "seq33 no node holds accessibility focus")
      val firstNode = a11yNodes.first()
      val firstId = views.virtualId(firstNode.id)
      views.focus(searchId)
      views.update(a11yNodes.drop(1) + ShellAccessibilityNode("seq33.extra", "button", "Extra", 0f, 0f, 10f, 10f))
      checkEq(views.virtualId("mobile.home.quick_search"), searchId, "seq33 virtual view IDs survive removed and added nodes")
      checkEq(views.virtualId(firstNode.id), null, "seq33 a removed node has no virtual view")
      checkEq(views.focusedVirtualId, searchId, "seq33 focus stays on a node that remains")
      views.update(a11yNodes)
      checkEq(views.virtualId(firstNode.id), firstId, "seq33 a node that returns keeps its virtual view ID")
      checkEq(views.virtualId("seq33.extra"), null, "seq33 the added node left again")
      views.update(a11yNodes.filter { it.id != "mobile.home.quick_search" })
      checkEq(views.focusedVirtualId, -1, "seq33 focus on a node that left clears")

      // The last accessibility service stops while a node holds focus: the system clears the
      // focus, and the host must send no event (the platform throws then). A service that
      // starts again focuses and clears the same nodes with events.
      var serviceOn = true
      val events = mutableListOf<Pair<Int, Int>>()
      val guarded = ShellAccessibilityViews(
        accessibilityEnabled = { serviceOn },
        sendEvent = { id, type ->
          if (!serviceOn) throw IllegalStateException("Accessibility off. Did you forget to check that?")
          events += id to type
        },
      )
      guarded.update(a11yNodes)
      val homeId = guarded.virtualId("mobile.tab.home")
        ?: throw AssertionError("seq33 Home tab must have a virtual view ID")
      val focusAction = AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS
      val clearAction = AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS
      val focusedEvent = AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED
      val clearedEvent = AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED
      // `(service runs, action, focus changes, focused node after, event sent)`
      listOf(
        listOf(true, focusAction, true, homeId, focusedEvent),
        listOf(false, clearAction, true, -1, null),
        listOf(false, clearAction, false, -1, null),
        listOf(true, focusAction, true, homeId, focusedEvent),
        listOf(true, clearAction, true, -1, clearedEvent),
      ).forEachIndexed { step, row ->
        serviceOn = row[0] as Boolean
        events.clear()
        val changed = guarded.performFocusAction(homeId, row[1] as Int)
        checkEq(changed, row[2], "seq33 accessibility focus step $step changes the focus")
        checkEq(guarded.focusedVirtualId, row[3], "seq33 accessibility focus step $step focused node")
        checkEq(events.map { it.second }, listOfNotNull(row[4]), "seq33 accessibility focus step $step events")
      }
      serviceOn = false
      events.clear()
      guarded.announce(homeId, AccessibilityEvent.TYPE_VIEW_CLICKED)
      checkEq(events.isEmpty(), true, "seq33 a click sends no event while accessibility is off")
      checkEq(NativeBridge.nativeShellSetSystemDark(shell, true), true, "seq33 shell follows system dark")
      checkEq(NativeBridge.nativeIsDarkTheme(shell), true, "seq33 shell turns dark")
      checkEq(NativeBridge.nativeShellSetSystemDark(shell, false), true, "seq33 shell follows system light")
      checkEq(NativeBridge.nativeIsDarkTheme(shell), false, "seq33 shell turns light")
      shellTap(shell, 1, "mobile.home.doc.")
      checkEq(NativeBridge.nativeShellRoute(shell), 5, "seq33 Home row opens the Page route")
      shellTap(shell, 2, "mobile.page.block.")
      val before = ime.readText()
      checkEq(ic.setComposingText("ni", 1), true, "seq33 page setComposingText")
      checkEq(ic.commitText("你好 Hi", 1), true, "seq33 page commitText")
      checkEq(ime.readText().length, before.length + 5, "seq33 page text grows by the committed text")
      checkEq(ime.readText().contains("你好 Hi"), true, "seq33 page text holds the committed text")
      checkEq(NativeBridge.nativeHandleBack(shell), true, "seq33 system back leaves the page")
      checkEq(NativeBridge.nativeShellRoute(shell), 1, "seq33 back returns to Home")
      NativeBridge.nativeTakeSoftwareKeyboardRequest(shell)
      shellTap(shell, 3, "mobile.home.quick_search")
      checkEq(NativeBridge.nativeShellRoute(shell), 4, "seq33 Quick search opens Search")
      shellTap(shell, 4, "mobile.search.input")
      checkEq(NativeBridge.nativeTakeSoftwareKeyboardRequest(shell), true, "seq33 Search focus requests the IME once")
      checkEq(NativeBridge.nativeWantsSoftwareKeyboard(shell), true, "seq33 focused Search wants the IME")
      checkEq(ime.readText(), "", "seq33 Search launches with an empty query")
      var accessibilityEnabled = false
      var countReads = 0
      var jsonReads = 0
      val searchViews = ShellAccessibilityViews(
        accessibilityEnabled = { accessibilityEnabled },
        readPublishCount = { handle ->
          countReads++
          NativeBridge.nativeShellAccessibilityPublishCount(handle)
        },
        readJson = { handle ->
          jsonReads++
          NativeBridge.nativeShellAccessibilityJson(handle)
        },
      )
      checkEq(searchViews.refresh(shell), false, "seq33 accessibility disabled skips refresh")
      checkEq(countReads to jsonReads, 0 to 0, "seq33 accessibility disabled does not read JNI")
      accessibilityEnabled = true
      checkEq(searchViews.refresh(shell), true, "seq33 first root access reads the Search tree")
      val searchVirtualId = checkNotNull(searchViews.virtualId("mobile.search.input"))
      checkEq(searchViews.node(searchVirtualId)?.value, "", "seq33 Search virtual node starts empty")
      checkEq(searchViews.refresh(shell), false, "seq33 unchanged publication skips refresh")
      checkEq(countReads to jsonReads, 2 to 1, "seq33 unchanged publication does not read JSON")
      checkEq(ic.commitText("同步", 1), true, "seq33 Search commitText")
      checkEq(ime.readText(), "同步", "seq33 Search query holds the committed text")
      NativeBridge.nativeOnFrameTick(shell, 80_000_000L)
      checkEq(searchViews.refresh(shell), true, "seq33 frame refresh sees the new publication")
      val search = checkNotNull(searchViews.node(searchVirtualId))
      checkEq(search.value, "同步", "seq33 same virtual node exposes live Search without a root query")
      checkEq(search.expanded to search.busy, null to false, "seq33 JNI Search has no expanded or busy state")
      val searchText = search.accessibilityText(26)
      checkEq(searchText.text to searchText.hint,
        "同步" to search.name, "seq33 Android exposes Search content and label separately")
      accessibilityEnabled = false
      checkEq(searchViews.refresh(shell), false, "seq33 stopped service skips refresh")
      checkEq(countReads to jsonReads, 3 to 2, "seq33 stopped service leaves JNI read counts unchanged")
      var steps = 0
      while (NativeBridge.nativeHandleBack(shell)) {
        steps += 1
        checkEq(steps < 8, true, "seq33 back reaches the root route")
      }
      checkEq(NativeBridge.nativeShellRoute(shell), 1, "seq33 back unwinds to Home")
    } finally {
      NativeBridge.nativeDestroyHost(shell)
    }

    val first = openShell()
    var saved = ""
    val firstId: String
    val freshDir = File(shellBase, "local")
    val previousRows: Set<String>
    try {
      firstId = bootstrapShell(first, freshDir)
      NativeBridge.nativeOnFrameTick(first, 1L)
      previousRows = ShellAccessibilityNode.parse(NativeBridge.nativeShellAccessibilityJson(first) ?: "")
        .map { it.id }.toSet()
      shellTap(first, 10, "mobile.tab.new_page")
      checkEq(NativeBridge.nativeShellRoute(first), 5, "seq33 new document opens the Page route")
      shellTap(first, 11, "mobile.page.block.")
      val ic = AffineSurfaceView.createInputConnection({ first })
      checkEq(ic.commitText("Saved 本地", 1), true, "seq33 local page commitText")
      saved = NativeBridge.nativeGetUtf16Text(first)
      checkEq(saved.contains("Saved 本地"), true, "seq33 local page holds the committed text")
      checkEq(NativeBridge.nativeShellFlushWorkspace(first) >= 0L, true, "seq33 flush commits the shell edits")
    } finally {
      NativeBridge.nativeDestroyHost(first)
    }
    val reopened = openShell()
    try {
      checkEq(bootstrapShell(reopened, freshDir), firstId, "seq33 empty WebView reopens the same workspace")
      NativeBridge.nativeOnFrameTick(reopened, 1L)
      val newRow = ShellAccessibilityNode.parse(NativeBridge.nativeShellAccessibilityJson(reopened) ?: "")
        .first { it.id.startsWith("mobile.home.doc.") && it.id !in previousRows }
      shellTap(reopened, 12, newRow.id)
      checkEq(NativeBridge.nativeShellRoute(reopened), 5, "seq33 reopened row opens the page")
      shellTap(reopened, 13, "mobile.page.block.")
      checkEq(NativeBridge.nativeGetUtf16Text(reopened), saved, "seq33 cold reopen shows the flushed text")
    } finally {
      NativeBridge.nativeDestroyHost(reopened)
    }

    // A share on first launch and another with an open draft each have their own page.
    val shareDir = File(shellBase, "shares")
    val writer = openShell()
    val workspace: String
    val draft: String
    val clips = mapOf("first-share" to "CedarLarkClip", "second-share" to "PapayaOrioleClip")
    fun verifyDraft(h: Long) {
      val snapshot = checkNotNull(NativeBridge.nativeGetActivePageSnapshotJson(h))
      checkEq(snapshot.contains("OrchardDraft"), true, "seq33 keep the draft title")
      checkEq(clips.values.none { snapshot.contains(it) }, true, "seq33 no share block in the draft")
      checkEq(NativeBridge.nativeGetUtf16Text(h), "Green", "seq33 keep only the draft body")
    }
    try {
      val shares = ShellShares(writer, shareDir)
      shares.stage("first-share", clips.getValue("first-share"))
      workspace = bootstrapShell(writer, shareDir, shares)
      shares.deliver("first-share")
      NativeBridge.nativeOnFrameTick(writer, 1L)
      shellTap(writer, 20, "mobile.tab.new_page")
      val ic = AffineSurfaceView.createInputConnection({ writer })
      shellTap(writer, 21, "mobile.page.title")
      checkEq(ic.commitText("OrchardDraft", 1), true, "seq33 name the draft")
      NativeBridge.nativeOnFrameTick(writer, 350_000_000L)
      shellTap(writer, 22, "mobile.page.block.")
      checkEq(ic.commitText("Green", 1), true, "seq33 write the draft")
      val snapshot = checkNotNull(NativeBridge.nativeGetActivePageSnapshotJson(writer))
      draft = checkNotNull(NativeBridge.nativeExtractJsonStringField(snapshot, "docId"))
      shares.stage("second-share", clips.getValue("second-share"))
      shares.deliver("second-share")
      NativeBridge.nativeOnFrameTick(writer, 360_000_000L)
      checkEq(NativeBridge.nativeShellRoute(writer), 5, "seq33 stay on the open draft")
      shellTap(writer, 23, "mobile.page.block.")
      verifyDraft(writer)
    } finally {
      NativeBridge.nativeDestroyHost(writer)
    }
    val reader = openShell()
    try {
      checkEq(bootstrapShell(reader, shareDir), workspace, "seq33 reopen the share workspace")
      fun openPage(id: String, frame: Long) {
        checkEq(NativeBridge.nativeShellOpenUrl(reader, "affine://workspace/$workspace/$id"), true, "seq33 open $id")
        NativeBridge.nativeOnFrameTick(reader, frame * 16_000_000L)
        shellTap(reader, frame + 1, "mobile.page.block.")
        val snapshot = checkNotNull(NativeBridge.nativeGetActivePageSnapshotJson(reader))
        checkEq(NativeBridge.nativeExtractJsonStringField(snapshot, "docId"), id, "seq33 restore the requested page")
      }
      openPage(draft, 30)
      verifyDraft(reader)
      for ((index, entry) in clips.entries.withIndex()) {
        val item = "${entry.key}-0"
        checkEq(NativeBridge.nativeShareIsDurablyCommitted(reader, "workspace:local:$workspace", item),
          true, "seq33 $item receipt survives restart")
        openPage("share-doc-$item", 32L + index * 2)
        checkEq(NativeBridge.nativeGetUtf16Text(reader), entry.value, "seq33 restore $item in its own page")
      }
    } finally {
      NativeBridge.nativeDestroyHost(reader)
    }

    val pendingDir = File(shellBase, "pending")
    val sender = openShell()
    try {
      bootstrapShell(sender, pendingDir)
      val shares = ShellShares(sender, pendingDir)
      shares.stage("old-share", "KeepOnDisk")
      val unbound = checkNotNull(shares.inbox.writeBatch(
        action = "android.intent.action.SEND", mimeType = "text/plain", subject = "Unknown",
        text = "NeverAssign", streamUris = emptyList(), streamBytes = emptyMap(), batchId = "unbound",
      ))
      checkEq(shares.inbox.listPendingBatches().contains(unbound), true, "seq33 preserve unbound manifest")
      checkEq(NativeBridge.nativeDataStoreSetString(pendingDir.absolutePath, "auth-vault:v1:https://example.com|u2", "new"),
        true, "seq33 change the account before restart")
    } finally {
      NativeBridge.nativeDestroyHost(sender)
    }
    val changed = openShell()
    try {
      val shares = ShellShares(changed, pendingDir)
      bootstrapShell(changed, pendingDir, shares)
      val original = shares.inbox.listPendingBatches()
      checkEq(NativeBridge.nativeIncomingShareScope(pendingDir.absolutePath), null, "seq33 no implicit account target")
      checkEq(ShareReceiverActivity.enqueueShare(pendingDir, java.util.concurrent.Executor { error("queued") }) {
        error("unscoped share persisted")
      }, false, "seq33 reject before scheduling attachment work")
      repeat(ShareDiskInbox.MAX_INGEST_ATTEMPTS + 1) {
        checkEq(shares.drain(), 0, "seq33 no import after an account change")
      }
      checkEq(shares.inbox.listPendingBatches(), original, "seq33 keep unresolved originals")
      checkEq(NativeBridge.nativeSharePendingCount(changed), 0, "seq33 no unbound items in the editor")
    } finally {
      NativeBridge.nativeDestroyHost(changed)
    }

    // The vault epoch is not the shell's account counter. Exercise both restore orders
    // and change the persisted session between native staging and the SQLite write.
    fun checkAccountShares() {
      val dir = File(shellBase, "account")
      val path = dir.absolutePath
      val origin = "https://app.affine.pro"
      val key = "auth-vault:v1:$origin|sample"
      fun save(meta: String) = check(NativeBridge.nativeDataStoreSetString(path, key, meta))
      val cipher = AuthTokenCipher(keyProvider = InMemoryAesKeyProvider(), explicitIvForJvm = true)
      fun session(epoch: Int, retired: String, generation: Int = 1) =
        """{"generation":$generation,"sessionEpoch":$epoch,"retiredEpochs":[$retired],"sealed":"${cipher.encrypt(origin, generation.toString())}"}"""
      fun event(h: Long, access: String) {
        val json = """{"type":"account","origin":"$origin","userId":"sample","access":"$access","restored":true}"""
        check(NativeBridge.nativeApplyCloudEvent(h, json))
      }
      val start = openShell()
      val workspaceKey: String
      try {
        workspaceKey = "workspace:local:" + bootstrapShell(start, dir)
        val installation = AuthSessionStore(path).getOrCreateInstallationId()
        event(start, "active")
        val anonymous = checkNotNull(NativeBridge.nativeIncomingShareScope(path))
        checkEq(NativeBridge.nativeBeginShellShareBatch(start, path, anonymous), null, "seq33 memory only")
        save(session(57, ""))
        val shares = ShellShares(start, dir)
        shares.stage("late", "LateRestore")
        val scope = checkNotNull(shares.inbox.listPendingBatches().single().scope)
        check(listOf(origin, "sample", installation).none { scope.contains(it) })
        save(session(57, "", 2))
        checkEq(NativeBridge.nativeIncomingShareScope(path), scope, "seq33 refresh keeps identity")
      } finally {
        NativeBridge.nativeDestroyHost(start)
      }
      val late = openShell()
      try {
        val shares = ShellShares(late, dir)
        bootstrapShell(late, dir, shares)
        checkEq(shares.drain(), 0, "seq33 disk only")
        event(late, "vault_locked")
        checkEq(shares.drain(), 0, "seq33 locked vault")
        event(late, "active")
        shares.deliver("late")
        event(late, "active")
        checkEq(shares.drain(), 0, "seq33 repeated restore")
        event(late, "reauth_required")
        shares.stage("expired", "LocalAccess")
        shares.deliver("expired")
        shares.stage("early", "EarlyRestore")
        val scope = checkNotNull(shares.inbox.listPendingBatches().single().scope)
        File(dir, "android-cloud-preferences.json").writeText(
          """{"ext.cloud.account":"[\"$origin\",\"previous\"]"}""",
        )
        checkEq(NativeBridge.nativeIncomingShareScope(path), scope, "seq33 cloud selection keeps local ownership")
      } finally {
        NativeBridge.nativeDestroyHost(late)
      }
      val early = openShell()
      try {
        val shares = ShellShares(early, dir)
        event(early, "active")
        bootstrapShell(early, dir, shares)
        shares.deliver("early")
        shares.stage("race", "KeepOriginal")
        val batch = shares.inbox.listPendingBatches().single()
        val item = batch.items.single()
        val target = shares.state.shareTarget(early, path, batch.scope) as ShareIntentBridge.ShareDrainTarget.DurableWorkspace
        checkEq(target.storageKey, workspaceKey, "seq33 begin on the displayed workspace")
        check(NativeBridge.nativeShareEnqueue(early, item.id, item.kind, item.title, item.content, item.mimeType))
        save("""{"retiredEpochs":[57]}""")
        checkEq(NativeBridge.nativeIngestSharedItems(early, workspaceKey, "", 1_764_000_000_020L, target.scope),
          0, "seq33 logout during staging")
        checkEq(NativeBridge.nativeSharePendingCount(early), 0, "seq33 drop stale staged items")
        checkEq(NativeBridge.nativeShareIsConsumed(early, item.id), false, "seq33 no standalone delivery")
        event(early, "signed_out")
        checkEq(shares.drain(), 0, "seq33 signed out")
        save(session(83, "57"))
        event(early, "active")
        checkEq(shares.drain(), 0, "seq33 same person in a new session")
        shares.stage("after-login", "NewSession")
        shares.drainOne("new session accepts only its own share")
        checkEq(NativeBridge.nativeShareIsDurablyCommitted(early, workspaceKey, "after-login-0"), true, "seq33 new receipt")
        checkEq(NativeBridge.nativeShareIsDurablyCommitted(early, workspaceKey, item.id), false, "seq33 no old receipt")
        checkEq(shares.inbox.listPendingBatches(), listOf(batch), "seq33 keep the old manifest unchanged")
      } finally {
        NativeBridge.nativeDestroyHost(early)
      }
    }
    checkAccountShares()

    // A remains editable while the first entry B is unavailable. A retry must only open B.
    val otherDir = File(shellBase, "other")
    val other = openShell()
    val otherId: String
    val otherDoc: String
    try {
      otherId = bootstrapShell(other, otherDir)
      NativeBridge.nativeOnFrameTick(other, 1L)
      shellTap(other, 10, "mobile.tab.new_page")
      shellTap(other, 11, "mobile.page.block.")
      val ic = AffineSurfaceView.createInputConnection({ other })
      checkEq(ic.commitText("OtherBody", 1), true, "seq33 create B page")
      otherDoc = checkNotNull(NativeBridge.nativeExtractJsonStringField(
        checkNotNull(NativeBridge.nativeGetActivePageSnapshotJson(other)), "docId",
      ))
      checkEq(NativeBridge.nativeShellFlushWorkspace(other) >= 0L, true, "seq33 flush B")
    } finally {
      NativeBridge.nativeDestroyHost(other)
    }
    val partial = openShell()
    try {
      val shares = ShellShares(partial, freshDir)
      val state = shares.state
      val coordinator = AndroidBootstrapCoordinator({ partial }, { freshDir.absolutePath })
      val probe = """{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"$otherId\",\"$firstId\"]"},"idbBlocked":true,"idbTouchCount":0}"""
      fun apply(run: Long, outcome: BootstrapOutcome) {
        checkEq(state.finish(run, outcome) {
          val ids = coordinator.releaseForShell(it)
          NativeBridge.nativeShellMountWorkspaces(partial, freshDir.absolutePath,
            AndroidBootstrapCoordinator.toJsonStringArray(ids), 1_764_000_000_000L)
        }, true, "seq33 record partial bootstrap")
        checkEq(NativeBridge.nativeStorageCheckpointAllPassive(partial), 0, "seq33 release bootstrap stores")
        for (id in listOf(firstId, otherId)) {
          checkEq(NativeBridge.nativeStorageClose(partial, "workspace:local:$id"), false,
            "seq33 no bootstrap handle remains for $id")
        }
        checkEq(state.workspaceMounted, true, "seq33 retain a mounted shell")
      }
      val firstRun = checkNotNull(state.begin(manual = true))
      val initial = coordinator.completeWithProbePayload(probe)
      checkEq(initial.failedWorkspaceIds, listOf(otherId), "seq33 B is missing")
      apply(firstRun, initial)
      checkEq(state.retryPlan, AndroidBootstrapCoordinator.Retry.FAILED_WORKSPACES, "seq33 retry B only")
      NativeBridge.nativeOnFrameTick(partial, 1L)
      shellTap(partial, 20, "mobile.tab.new_page")
      shellTap(partial, 21, "mobile.page.block.")
      val ic = AffineSurfaceView.createInputConnection({ partial })
      checkEq(ic.commitText("ActiveDraft", 1), true, "seq33 write in A before B recovers")
      val stillMissing = checkNotNull(state.begin(manual = false))
      val failedAgain = coordinator.retryFailedWorkspaces(initial)
      checkEq(failedAgain.failedWorkspaceIds, listOf(otherId), "seq33 B is still missing")
      apply(stillMissing, failedAgain)

      val pending = ArrayDeque<Runnable>()
      val worker = java.util.concurrent.Executor { pending.addLast(it) }
      fun receive(id: String) {
        ShareReceiverActivity.enqueueShare(freshDir, worker) { scope ->
          checkNotNull(shares.inbox.writeBatchWithStats(
            action = "android.intent.action.SEND", mimeType = "text/plain", subject = id, text = id,
            streamUris = emptyList(), streamBytes = emptyMap(), batchId = id, scope = scope,
          ).batch)
        }
      }
      receive("partial-mounted")
      pending.removeFirst().run()
      val partialScope = checkNotNull(shares.inbox.listPendingBatches().single().scope)
      val pendingTarget = ShareIntentBridge.ShareDrainTarget.PendingBootstrap
      val mountedKey = "workspace:local:$firstId"
      checkEq(NativeBridge.nativeBeginShellShareBatch(partial, freshDir.absolutePath, partialScope),
        mountedKey, "seq33 native accepts mounted A")
      for ((result, mounted, ready) in listOf(
        Triple(failedAgain, false, false),
        Triple(failedAgain.copy(imported = false), true, false),
        Triple(failedAgain.copy(connectedWorkspaceKeys = emptyList()), true, false),
        Triple(failedAgain.copy(connectedWorkspaceKeys = listOf("workspace:local:$otherId")), true, true),
      )) {
        val rejected = ShellBootstrapState(maxAutoRetries = 3)
        rejected.finish(checkNotNull(rejected.begin(manual = true)), result) { mounted }
        checkEq(rejected.shareOutcome != null, ready, "seq33 check readiness before the batch scope")
        checkEq(rejected.shareTarget(partial, freshDir.absolutePath, partialScope), pendingTarget,
          "seq33 do not deliver to A without a successful import, mount and matching connection")
      }
      for (scope in listOf(null, "invalid")) {
        checkEq(state.shareTarget(partial, freshDir.absolutePath, scope), pendingTarget,
          "seq33 missing or invalid scope stays pending while B is missing")
      }
      shares.drainOne("A accepts a new share while B is missing")
      checkEq(NativeBridge.nativeShareIsDurablyCommitted(partial, mountedKey, "partial-mounted-0"),
        true, "seq33 durable receipt in A while B is missing")
      checkEq(shares.inbox.hasPendingManifests(), false, "seq33 remove the original after receipt")
      checkEq(NativeBridge.nativeGetUtf16Text(partial), "ActiveDraft", "seq33 keep A draft after sharing")
      checkEq(state.retryPlan, AndroidBootstrapCoordinator.Retry.FAILED_WORKSPACES, "seq33 still retry B")

      val db = "workspaces/workspace/local/$otherId.db"
      File(otherDir, db).copyTo(File(freshDir, db))
      val retryRun = checkNotNull(state.begin(manual = false))
      val recovered = coordinator.retryFailedWorkspaces(failedAgain)
      checkEq(coordinator.shellWorkspaceIds(recovered), listOf(otherId, firstId), "seq33 restore allowlist order")
      checkEq(NativeBridge.nativeStorageCheckpointAllPassive(partial), 1, "seq33 only B needs a bootstrap store")
      checkEq(recovered.isComplete, true, "seq33 B recovered")
      apply(retryRun, recovered)
      NativeBridge.nativeOnFrameTick(partial, 360_000_000L)
      checkEq(NativeBridge.nativeGetUtf16Text(partial), "ActiveDraft", "seq33 inserting B preserves the A editor")
      checkEq(state.retryPlan, AndroidBootstrapCoordinator.Retry.NONE, "seq33 no more retries")

      // Stop the attachment worker before the second batch arrives. Switch to B before it runs.
      receive("blocked")
      val scopeA = checkNotNull(NativeBridge.nativeIncomingShareScope(freshDir.absolutePath))
      receive("queued")
      checkEq(pending.size, 2, "seq33 two independent receives wait for the worker")
      checkEq(shares.inbox.hasPendingManifests(), false, "seq33 no payload writes before the worker runs")
      checkEq(NativeBridge.nativeShellOpenUrl(partial, "affine://workspace/$otherId/$otherDoc"), true,
        "seq33 B appears in the same running shell")
      // The shell switches to B after the commit of A that is in progress.
      waitFor(partial, 400_000_000L, "B page must show") {
        NativeBridge.nativeGetActivePageSnapshotJson(partial)
          ?.takeIf { NativeBridge.nativeExtractJsonStringField(it, "docId") == otherDoc }
      }
      shellTap(partial, 26, "mobile.page.block.")
      checkEq(NativeBridge.nativeGetUtf16Text(partial), "OtherBody", "seq33 B opens the recovered page")
      val scopeB = checkNotNull(NativeBridge.nativeIncomingShareScope(freshDir.absolutePath))
      checkEq(scopeA != scopeB, true, "seq33 mounts have distinct destinations")
      receive("current")
      pending.forEach { it.run() }
      checkEq(shares.inbox.listPendingBatches().associate { it.batchId to it.scope },
        mapOf("blocked" to scopeA, "queued" to scopeA, "current" to scopeB), "seq33 capture before scheduling")
      shares.drainOne("only the B batch can import")
      checkEq(shares.inbox.listPendingBatches().map { it.batchId }.toSet(), setOf("blocked", "queued"),
        "seq33 A originals remain on disk")
      checkEq(NativeBridge.nativeShareIsDurablyCommitted(partial, "workspace:local:$otherId", "current-0"),
        true, "seq33 B receipt")
    } finally {
      NativeBridge.nativeDestroyHost(partial)
    }

    // Retry plan: an outcome without a mounted shell workspace reads the allowlist again.
    val completeOutcome = BootstrapOutcome(
      imported = true,
      canCreateDefaultWorkspace = false,
      connectedWorkspaceKeys = emptyList(),
      failedWorkspaceIds = emptyList(),
      preservedLocalWorkspaceRaw = null,
    )
    listOf(
      Triple(null, false, AndroidBootstrapCoordinator.Retry.RESTART),
      Triple(completeOutcome.copy(imported = false), false, AndroidBootstrapCoordinator.Retry.RESTART),
      Triple(completeOutcome, false, AndroidBootstrapCoordinator.Retry.RESTART),
      Triple(completeOutcome, true, AndroidBootstrapCoordinator.Retry.NONE),
      Triple(
        completeOutcome.copy(failedWorkspaceIds = listOf("ws-missing")),
        false,
        AndroidBootstrapCoordinator.Retry.RESTART,
      ),
    ).forEach { (outcome, mounted, expected) ->
      checkEq(
        AndroidBootstrapCoordinator.retryPlan(outcome, mounted),
        expected,
        "seq33 retry plan for imported=${outcome?.imported} complete=${outcome?.isComplete} mounted=$mounted",
      )
    }

    // Lifecycle entries (`onResume`, `onNewIntent`): while no shell workspace is mounted (the
    // mount failed, or the allowlist had no workspace yet), the same activity reads the
    // allowlist again until a workspace mounts, at most three times in a row, and drains shares
    // once nothing is left to retry or the retries ran out.
    // `(mount results of the runs, resumes, bootstrap runs, share drains, mounted)`
    listOf(
      listOf(listOf(false, true), 2, 2, 1, true),
      listOf(listOf(false, false, false, false, false), 5, 4, 2, false),
      listOf(listOf(null, true), 2, 2, 1, true),
      listOf(listOf<Boolean?>(null, null, null, null, null), 5, 4, 2, false),
      listOf(listOf(true), 1, 1, 1, true),
    ).forEach { row ->
      @Suppress("UNCHECKED_CAST")
      val mounts = ArrayDeque(row[0] as List<Boolean?>)
      val resumes = row[1] as Int
      val state = ShellBootstrapState(maxAutoRetries = 3)
      var runs = 0
      var drains = 0
      fun bootstrapRun(manual: Boolean) {
        val run = state.begin(manual) ?: return
        runs += 1
        state.finish(run, completeOutcome) { if (mounts.isEmpty()) false else mounts.removeFirst() }
      }
      bootstrapRun(manual = true)
      repeat(resumes) {
        state.onLifecycleEntry(retry = { bootstrapRun(manual = false) }, drainShares = { drains += 1 })
      }
      val label = "seq33 lifecycle mounts=${row[0]} resumes=$resumes"
      checkEq(runs, row[2], "$label bootstrap runs")
      checkEq(drains, row[3], "$label share drains")
      checkEq(state.workspaceMounted, row[4], "$label mounted")
    }
    // A manual retry after the automatic retries ran out starts a fresh budget, and an
    // outcome of a replaced run is dropped.
    run {
      val state = ShellBootstrapState(maxAutoRetries = 1)
      val first = state.begin(manual = true)!!
      state.finish(first, completeOutcome) { null }
      val auto = state.begin(manual = false)!!
      state.finish(auto, completeOutcome) { null }
      checkEq(state.begin(manual = false), null, "seq33 automatic retries stop at the limit")
      val manual = state.begin(manual = true)!!
      checkEq(state.begin(manual = true), null, "seq33 a run in flight blocks another run")
      checkEq(state.finish(auto, completeOutcome) { true }, false, "seq33 a replaced run is dropped")
      checkEq(state.finish(manual, completeOutcome) { true }, true, "seq33 the manual retry records its outcome")
      checkEq(state.workspaceMounted, true, "seq33 the manual retry mounts the workspace")
      checkEq(state.wantsAutoRetry, false, "seq33 nothing is left to retry")
    }

    // Run posted tasks explicitly. The production Handler uses the same queue and budget.
    val probeFailed = completeOutcome.copy(imported = false, probeFailure = BootstrapOutcome.ProbeFailure.NO_RESULT)
    for (order in listOf("result-first", "resume-first", "paused", "cancel", "manual", "destroy", "exhaust")) {
      val tasks = ArrayDeque<Runnable>()
      val delays = mutableListOf<Long>()
      val gate = ShellBootstrapState(3) { check(tasks.remove(it)) }
      val firstRun = checkNotNull(gate.begin(true))
      var run = firstRun
      fun schedule() = gate.scheduleProbeRetry(
        post = { task, delay -> tasks.addLast(task); delays.add(delay) },
        retry = { run = checkNotNull(gate.begin(false)) },
      )
      fun resume() {
        gate.onResume()
        gate.onLifecycleEntry(retry = ::schedule, drainShares = {})
      }
      fun fail() {
        check(gate.finish(run, probeFailed) { null })
        check(!gate.finish(run, completeOutcome) { error("duplicate mount") })
        schedule()
      }
      if (order != "result-first") resume()
      if (order == "paused") gate.onPause()
      fail()
      check(gate.probeRetryPending)
      if (order == "paused" || order == "result-first") {
        checkEq(tasks.size, 0, "seq33 $order no background task")
        resume()
      }
      resume()
      checkEq(tasks.size, 1, "seq33 $order one delayed retry")
      val stale = tasks.first()
      when (order) {
        "cancel", "destroy" -> {
          if (order == "cancel") gate.onPause() else gate.onDestroy()
          check(tasks.isEmpty())
          stale.run()
          checkEq(run, firstRun, "seq33 $order ignore a cancelled task")
          if (order == "destroy") continue
          resume()
        }
        "manual" -> {
          run = checkNotNull(gate.begin(true))
          check(tasks.isEmpty())
          stale.run()
        }
      }
      if (order != "manual") tasks.removeFirst().run()
      checkEq(run, firstRun + 1, "seq33 $order retry once")
      resume()
      check(tasks.isEmpty() && gate.begin(false) == null)
      check(!gate.finish(firstRun, completeOutcome) { error("stale mount") })
      if (order == "exhaust") {
        repeat(2) { fail(); tasks.removeFirst().run() }
        fail()
        resume()
        check(!gate.probeRetryPending)
        checkEq(delays, listOf(250L, 500L, 1000L), "seq33 shared retry budget")
        check(tasks.isEmpty() && gate.begin(false) == null)
        run = checkNotNull(gate.begin(true))
      }
      check(gate.finish(run, completeOutcome) { true })
      schedule()
      check(gate.workspaceMounted && tasks.isEmpty() && !gate.probeRetryPending)
    }
    run {
      val state = ShellBootstrapState(3)
      val active = checkNotNull(state.begin(true))
      state.onDestroy()
      check(!state.finish(active, probeFailed) { error("mount after destroy") })
    }

    // A failed probe cannot create a workspace. A retry reads the catalog again.
    val bootShell = openShell()
    try {
      check(!NativeBridge.nativeShellHasMountedWorkspace(bootShell))
      var live = bootShell
      val start = AndroidBootstrapCoordinator({ live }, { freshDir.absolutePath })
      for (case in listOf("throw", "destroy", "absent", "filtered", "invalid")) {
        var late: ((String?, Boolean) -> Unit)? = null
        val results = mutableListOf<BootstrapOutcome>()
        start.start(capture = { done ->
          late = done
          when (case) {
            "throw" -> error("WebView failed to start")
            "destroy" -> live = 0L
            "absent" -> done(null, true)
            "filtered" -> done(null, false)
            "invalid" -> done("{}", false)
          }
        }, onComplete = { results.add(it) })
        checkNotNull(late)(emptyProbe, false)
        live = bootShell
        if (case == "destroy") {
          check(results.isEmpty())
          continue
        }
        val result = results.single()
        val expected = when (case) {
          "throw" -> BootstrapOutcome.ProbeFailure.START_FAILED
          "absent" -> BootstrapOutcome.ProbeFailure.NO_RESULT
          else -> null
        }
        checkEq(result.probeFailure, expected, "seq33 $case probe failure")
        val gate = ShellBootstrapState(3)
        gate.onResume()
        check(gate.finish(checkNotNull(gate.begin(true)), result) { null })
        var scheduled = false
        gate.scheduleProbeRetry(post = { _, _ -> scheduled = true }, retry = {})
        checkEq(gate.probeRetryPending, expected != null, "seq33 $case pending probe")
        checkEq(scheduled, expected != null, "seq33 $case delayed retry")
        check(!result.imported && result.connectedWorkspaceKeys.isEmpty())
      }
      val coordinator = AndroidBootstrapCoordinator({ bootShell }, { freshDir.absolutePath })
      val failed = coordinator.completeWithProbePayload(null)
      checkEq(coordinator.shellWorkspaceIds(failed), emptyList<String>(), "seq33 failed probe mounts nothing")
      val listed = coordinator.completeWithProbePayload(emptyProbe)
      val workspaceIds = coordinator.releaseForShell(listed)
      checkEq(workspaceIds, listOf(firstId), "seq33 retried bootstrap finds the registered workspace")
      checkEq(
        NativeBridge.nativeShellMountWorkspaces(bootShell, freshDir.absolutePath, AndroidBootstrapCoordinator.toJsonStringArray(workspaceIds), 3_000L),
        true,
        "seq33 retried bootstrap mounts the workspace in the running host",
      )
      check(NativeBridge.nativeShellHasMountedWorkspace(bootShell))
      NativeBridge.nativeOnFrameTick(bootShell, 1L)
      checkEq(
        ShellAccessibilityNode.parse(NativeBridge.nativeShellAccessibilityJson(bootShell) ?: "")
          .any { it.id.startsWith("mobile.home.doc.") },
        true,
        "seq33 mounted workspace shows its page on Home",
      )
    } finally {
      NativeBridge.nativeDestroyHost(bootShell)
    }
  } finally {
    shellBase.deleteRecursively()
  }

  websocketUpgradeChecks()
  maskedWebSocketFrameChecks()
  boundedCloudHttpChecks()
  cloudEventDispatchChecks()
  shellAccessibilityContentThrottleChecks()
  println("Kotlin JNI Android host parity check passed (33/33 sequences and cloud transport checks)")
}

private fun shellAccessibilityContentThrottleChecks() {
  var nowNanos = 1_000_000_000L
  var clockCalls = 0
  val emits = mutableListOf<Long>()
  var scheduledTask: Runnable? = null
  var scheduledDelayMs: Long? = null
  var scheduleCount = 0
  var cancelCount = 0

  val throttle = ShellAccessibilityContentThrottle(
    windowNanos = 100_000_000L,
    clockNanos = {
      clockCalls += 1
      nowNanos
    },
    scheduleTrailing = { delayMs, task ->
      scheduleCount += 1
      scheduledDelayMs = delayMs
      scheduledTask = task
    },
    cancelTrailing = { task ->
      cancelCount += 1
      if (scheduledTask === task) {
        scheduledTask = null
        scheduledDelayMs = null
      }
    },
    emitContentChanged = { emits += nowNanos },
  )

  // 0. Idle frame with no pending change never reads the clock.
  throttle.onSync(treeChanged = false)
  checkEq(clockCalls, 0, "throttle idle sync skips clock read")
  checkEq(emits.size, 0, "throttle idle sync emits nothing")

  // 1. Leading edge emits immediately with no trailing callback.
  throttle.onSync(treeChanged = true)
  checkEq(emits, listOf(1_000_000_000L), "throttle leading edge emits immediately")
  checkEq(scheduleCount, 0, "throttle leading edge schedules no trailing task")

  // 2. Updates within 40 ms coalesce into a single deduplicated trailing callback.
  nowNanos = 1_016_000_000L
  throttle.onSync(treeChanged = true)
  checkEq(emits.size, 1, "throttle suppresses emit at +16ms")
  checkEq(scheduleCount to scheduledDelayMs, 1 to 84L, "throttle schedules 84ms trailing flush")
  nowNanos = 1_032_000_000L
  throttle.onSync(treeChanged = true)
  nowNanos = 1_040_000_000L
  throttle.onSync(treeChanged = true)
  checkEq(emits.size, 1, "throttle suppresses repeated updates within 40ms")
  checkEq(scheduleCount, 1, "throttle deduplicates trailing schedule within window")

  // 3. A doFrame arriving at +100ms flushes pending change even if treeChanged=false, cancelling trailing.
  val staleTask = checkNotNull(scheduledTask)
  nowNanos = 1_100_000_000L
  throttle.onSync(treeChanged = false)
  checkEq(emits, listOf(1_000_000_000L, 1_100_000_000L), "throttle flushes pending change on doFrame at 100ms")
  checkEq(cancelCount to scheduledTask, 1 to null, "throttle cancels trailing task when doFrame flushes")
  staleTask.run()
  checkEq(emits.size, 2, "cancelled trailing task does not emit")

  // 4. Early trailing callback at +99.5ms reschedules once for 1ms without premature emit, then flushes.
  nowNanos = 1_120_000_000L
  throttle.onSync(treeChanged = true)
  checkEq(scheduleCount to scheduledDelayMs, 2 to 80L, "throttle schedules 80ms trailing flush after +20ms")
  nowNanos = 1_199_500_000L
  checkNotNull(scheduledTask).run()
  checkEq(emits.size, 2, "early trailing callback at +99.5ms does not emit prematurely")
  checkEq(scheduleCount to scheduledDelayMs, 3 to 1L, "early trailing callback reschedules 1ms")
  nowNanos = 1_200_500_000L
  checkNotNull(scheduledTask).run()
  checkEq(emits, listOf(1_000_000_000L, 1_100_000_000L, 1_200_500_000L), "throttle trailing task flushes once after window")

  // 5. cancel() on detach/destroy drops pending state and prevents trailing emission.
  nowNanos = 1_210_500_000L
  throttle.onSync(treeChanged = true)
  val detachedTask = checkNotNull(scheduledTask)
  throttle.cancel()
  checkEq(cancelCount to scheduledTask, 2 to null, "throttle cancel clears scheduled trailing task")
  nowNanos = 1_310_500_000L
  detachedTask.run()
  checkEq(emits.size, 3, "cancelled throttle never emits on trailing task after detach")
}
