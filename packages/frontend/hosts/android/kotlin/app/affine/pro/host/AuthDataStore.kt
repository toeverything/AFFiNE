package app.affine.pro.host

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import java.net.URL
import java.nio.charset.StandardCharsets
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.MessageDigest
import java.security.ProviderException
import java.security.SecureRandom
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/**
 * Pure-Kotlin RFC 4648 Base64 (`NO_WRAP`, standard alphabet with `=` padding).
 *
 * Works identically on Android API 24+ (where `java.util.Base64` does not exist)
 * and desktop JVM parity tests (where `android.util.Base64` is a stub).
 */
object Rfc4648Base64 {
  private const val ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

  private val DECODE_TABLE = IntArray(128) { -1 }.apply {
    for (i in ALPHABET.indices) {
      this[ALPHABET[i].code] = i
    }
  }

  fun encode(bytes: ByteArray): String {
    if (bytes.isEmpty()) return ""
    val out = StringBuilder(((bytes.size + 2) / 3) * 4)
    var i = 0
    while (i < bytes.size) {
      val b0 = bytes[i].toInt() and 0xFF
      val has1 = i + 1 < bytes.size
      val has2 = i + 2 < bytes.size
      val b1 = if (has1) bytes[i + 1].toInt() and 0xFF else 0
      val b2 = if (has2) bytes[i + 2].toInt() and 0xFF else 0
      val triple = (b0 shl 16) or (b1 shl 8) or b2
      out.append(ALPHABET[(triple ushr 18) and 0x3F])
      out.append(ALPHABET[(triple ushr 12) and 0x3F])
      out.append(if (has1) ALPHABET[(triple ushr 6) and 0x3F] else '=')
      out.append(if (has2) ALPHABET[triple and 0x3F] else '=')
      i += 3
    }
    return out.toString()
  }

  fun decode(input: String): ByteArray {
    if (input.isEmpty()) return ByteArray(0)
    require(input.length % 4 == 0) { "invalid base64 length: ${input.length}" }
    val pad = when {
      input.endsWith("==") -> 2
      input.endsWith("=") -> 1
      else -> 0
    }
    val out = ByteArray((input.length / 4) * 3 - pad)
    var outIdx = 0
    var i = 0
    while (i < input.length) {
      val c0 = decodeChar(input[i])
      val c1 = decodeChar(input[i + 1])
      val ch2 = input[i + 2]
      val ch3 = input[i + 3]
      val c2 = if (ch2 == '=') 0 else decodeChar(ch2)
      val c3 = if (ch3 == '=') 0 else decodeChar(ch3)
      val triple = (c0 shl 18) or (c1 shl 12) or (c2 shl 6) or c3
      out[outIdx++] = ((triple ushr 16) and 0xFF).toByte()
      if (ch2 != '=' && outIdx < out.size) {
        out[outIdx++] = ((triple ushr 8) and 0xFF).toByte()
      }
      if (ch3 != '=' && outIdx < out.size) {
        out[outIdx++] = (triple and 0xFF).toByte()
      }
      i += 4
    }
    return out
  }

  private fun decodeChar(ch: Char): Int {
    val code = ch.code
    val v = if (code < DECODE_TABLE.size) DECODE_TABLE[code] else -1
    require(v >= 0) { "invalid base64 character: $ch" }
    return v
  }
}


/**
 * Key provider backing `AuthTokenCipher`.
 *
 * Production Android builds use [AndroidKeyStoreKeyProvider]; desktop JVM
 * parity checks use [InMemoryAesKeyProvider].
 */
interface SecretKeyProvider {
  fun getOrCreateKey(alias: String): SecretKey
}

/**
 * Production Android Keystore AES-256-GCM provider aligned with `0.27.5` `AuthPlugin.kt`.
 */
class AndroidKeyStoreKeyProvider : SecretKeyProvider {
  override fun getOrCreateKey(alias: String): SecretKey {
    val store = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
    (store.getEntry(alias, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
    generator.init(
      KeyGenParameterSpec.Builder(
        alias,
        KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
      )
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setRandomizedEncryptionRequired(true)
        .build(),
    )
    return generator.generateKey()
  }

  companion object {
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
  }
}

/**
 * Deterministic-test-friendly in-memory AES-256 key provider for JVM parity runs.
 */
class InMemoryAesKeyProvider(
  private val random: SecureRandom = SecureRandom(),
) : SecretKeyProvider {
  private val keys = ConcurrentHashMap<String, SecretKey>()

  override fun getOrCreateKey(alias: String): SecretKey =
    keys.computeIfAbsent(alias) {
      val raw = ByteArray(32)
      random.nextBytes(raw)
      SecretKeySpec(raw, "AES")
    }
}

/** The outcome of [AuthTokenCipher.open]. */
sealed class OpenResult {
  data class Plaintext(val text: String) : OpenResult()

  /** The envelope is malformed or fails its GCM tag. */
  object Corrupt : OpenResult()

  /** The Keystore key cannot be used now (Direct Boot, a locked device, a busy Keystore). */
  object Unavailable : OpenResult()
}

/**
 * AES/GCM/NoPadding (12-byte IV, 128-bit GCM tag) session cipher producing the
 * exact `0.27.5` `v1:<base64_iv>:<base64_ciphertext_and_tag>` format.
 *
 * The cipher never deletes or replaces a key. A key that cannot be used now reports
 * [OpenResult.Unavailable] (Rust `VaultError::TemporarilyUnavailable`), so a locked device
 * never signs an account out and never loses an entry.
 */
class AuthTokenCipher(
  private val keyProvider: SecretKeyProvider = AndroidKeyStoreKeyProvider(),
  private val explicitIvForJvm: Boolean = false,
  private val random: SecureRandom = SecureRandom(),
) {
  fun encrypt(endpoint: String, plaintext: String): String {
    val cipher = Cipher.getInstance(TRANSFORMATION)
    val key = keyProvider.getOrCreateKey(NativeBridge.nativeKeystoreAlias(endpoint))
    if (explicitIvForJvm) {
      val iv = ByteArray(GCM_IV_LEN)
      random.nextBytes(iv)
      cipher.init(Cipher.ENCRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
    } else {
      cipher.init(Cipher.ENCRYPT_MODE, key)
    }
    val ciphertext = cipher.doFinal(plaintext.toByteArray(StandardCharsets.UTF_8))
    return "$VERSION_PREFIX:${Rfc4648Base64.encode(cipher.iv)}:${Rfc4648Base64.encode(ciphertext)}"
  }

  /** Seal `plaintext` for the vault. Returns a Keystore status and the envelope bytes. */
  fun seal(endpoint: String, plaintext: ByteArray): Pair<Int, ByteArray> = try {
    KEYSTORE_OK to encrypt(endpoint, String(plaintext, StandardCharsets.UTF_8))
      .toByteArray(StandardCharsets.UTF_8)
  } catch (error: Exception) {
    when (error) {
      is GeneralSecurityException, is ProviderException, is IllegalStateException ->
        KEYSTORE_UNAVAILABLE to ByteArray(0)
      else -> throw error
    }
  }

  fun open(endpoint: String, encoded: String): OpenResult {
    if (!NativeBridge.nativeValidateV1Ciphertext(encoded)) return OpenResult.Corrupt
    val parts = encoded.split(":")
    val iv = runCatching { Rfc4648Base64.decode(parts[1]) }.getOrNull() ?: return OpenResult.Corrupt
    val ciphertext = runCatching { Rfc4648Base64.decode(parts[2]) }.getOrNull()
      ?: return OpenResult.Corrupt
    return try {
      val cipher = Cipher.getInstance(TRANSFORMATION)
      val key = keyProvider.getOrCreateKey(NativeBridge.nativeKeystoreAlias(endpoint))
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
      OpenResult.Plaintext(String(cipher.doFinal(ciphertext), StandardCharsets.UTF_8))
    } catch (_: AEADBadTagException) {
      OpenResult.Corrupt
    } catch (error: Exception) {
      when (error) {
        is GeneralSecurityException, is ProviderException, is IllegalStateException ->
          OpenResult.Unavailable
        else -> throw error
      }
    }
  }

  companion object {
    const val TRANSFORMATION = "AES/GCM/NoPadding"
    const val VERSION_PREFIX = "v1"
    const val GCM_IV_LEN = 12
    const val GCM_TAG_BITS = 128
    const val KEYSTORE_OK = 0
    const val KEYSTORE_CORRUPT = 1
    const val KEYSTORE_UNAVAILABLE = 2
  }
}

/**
 * The `0.27.5` Jetpack Preferences DataStore (`<filesDir>/datastore/auth-sessions.preferences_pb`)
 * entries that the host still owns: the device installation ID. Rust `AndroidCredentialVault`
 * keeps the credentials in the same file and imports the `0.27.5` `auth-token:` sessions once.
 */
class AuthSessionStore(private val filesDir: String) {
  /**
   * Atomically reads `auth-installation-id` or persists [fallbackUuid] inside a
   * single Rust per-file lock critical section. Throws [IllegalStateException]
   * on `"ERROR:..."` so a corrupt DataStore never silently overwrites disk.
   */
  fun getOrCreateInstallationId(fallbackUuid: String = UUID.randomUUID().toString()): String {
    val result = NativeBridge.nativeDataStoreGetOrCreateString(
      filesDir,
      INSTALLATION_ID_KEY,
      fallbackUuid,
    )
    if (result.startsWith("OK:")) {
      val persisted = result.substring(3)
      if (persisted.isNotEmpty()) return persisted
    }
    throw IllegalStateException("Refusing to overwrite installationId on DataStore error: $result")
  }

  companion object {
    const val INSTALLATION_ID_KEY = "auth-installation-id"
  }
}

/**
 * A minimal RFC 6455 WebSocket client for the cloud sync socket. The platform has no
 * WebSocket client without extra libraries. Client frames are masked; the reader thread
 * answers pings and joins fragmented messages.
 */
class MiniWebSocket(
  private val url: URI,
  private val headers: List<Pair<String, String>>,
  private val listener: Listener,
) {
  interface Listener {
    fun onOpen()
    fun onText(text: String)
    fun onBinary(bytes: ByteArray)
    fun onClosed(reason: String)
  }

  private val random = SecureRandom()
  private val writeLock = Any()
  @Volatile private var socket: Socket? = null
  @Volatile private var output: OutputStream? = null
  @Volatile private var closed = false

  /** Connect and read frames until the socket closes. Blocks the calling thread. */
  fun run() {
    val reason = try {
      val input = handshake()
      listener.onOpen()
      readFrames(input)
    } catch (error: Exception) {
      error.message ?: "socket error"
    }
    close()
    listener.onClosed(reason)
  }

  private fun handshake(): DataInputStream {
    val secure = url.scheme.equals("wss", ignoreCase = true)
    val host = url.host?.removePrefix("[")?.removeSuffix("]") ?: throw IOException("missing host")
    val port = if (url.port > 0) url.port else if (secure) 443 else 80
    val raw = if (secure) {
      val tls = SSLSocketFactory.getDefault().createSocket() as SSLSocket
      tls.connect(InetSocketAddress(host, port), CONNECT_TIMEOUT_MS)
      tls.startHandshake()
      if (!HttpsURLConnection.getDefaultHostnameVerifier().verify(host, tls.session)) {
        tls.close()
        throw IOException("certificate does not match the host")
      }
      tls
    } else {
      Socket().apply { connect(InetSocketAddress(host, port), CONNECT_TIMEOUT_MS) }
    }
    socket = raw
    val out = raw.getOutputStream()
    output = out
    val keyBytes = ByteArray(16).also(random::nextBytes)
    val key = Rfc4648Base64.encode(keyBytes)
    val path = (url.rawPath?.takeIf { it.isNotEmpty() } ?: "/") +
      (url.rawQuery?.let { "?$it" } ?: "")
    val hostHeader = if (url.port > 0) "${url.host}:${url.port}" else url.host
    val request = StringBuilder()
      .append("GET $path HTTP/1.1\r\n")
      .append("Host: $hostHeader\r\n")
      .append("Upgrade: websocket\r\nConnection: Upgrade\r\n")
      .append("Sec-WebSocket-Key: $key\r\nSec-WebSocket-Version: 13\r\n")
    for ((name, value) in headers) {
      if (name.any { it == '\r' || it == '\n' } || value.any { it == '\r' || it == '\n' }) continue
      request.append("$name: $value\r\n")
    }
    request.append("\r\n")
    synchronized(writeLock) {
      out.write(request.toString().toByteArray(StandardCharsets.UTF_8))
      out.flush()
    }
    val input = DataInputStream(BufferedInputStream(raw.getInputStream()))
    val status = readLine(input)
    if (!status.startsWith("HTTP/1.1 101")) throw IOException("upgrade refused: $status")
    var accept: String? = null
    while (true) {
      val line = readLine(input)
      if (line.isEmpty()) break
      val colon = line.indexOf(':')
      if (colon > 0 && line.substring(0, colon).trim().equals("Sec-WebSocket-Accept", ignoreCase = true)) {
        accept = line.substring(colon + 1).trim()
      }
    }
    if (accept != acceptFor(key)) throw IOException("invalid Sec-WebSocket-Accept")
    return input
  }

  private fun readFrames(input: DataInputStream): String {
    val message = ByteArrayOutputStream()
    var messageOpcode = 0
    while (true) {
      val b0 = input.read()
      if (b0 < 0) return "end of stream"
      val b1 = input.readUnsignedByte()
      val opcode = b0 and 0x0F
      val fin = (b0 and 0x80) != 0
      var length = (b1 and 0x7F).toLong()
      if (length == 126L) length = input.readUnsignedShort().toLong()
      if (length == 127L) length = input.readLong()
      if (length < 0 || length > MAX_MESSAGE_BYTES) throw IOException("frame too large")
      val mask = if ((b1 and 0x80) != 0) ByteArray(4).also(input::readFully) else null
      val payload = ByteArray(length.toInt()).also(input::readFully)
      if (mask != null) {
        for (i in payload.indices) payload[i] = (payload[i].toInt() xor mask[i % 4].toInt()).toByte()
      }
      when (opcode) {
        OP_TEXT, OP_BINARY, OP_CONTINUATION -> {
          if (opcode != OP_CONTINUATION) {
            message.reset()
            messageOpcode = opcode
          }
          if (message.size() + payload.size > MAX_MESSAGE_BYTES) throw IOException("message too large")
          message.write(payload)
          if (fin) {
            val bytes = message.toByteArray()
            message.reset()
            if (messageOpcode == OP_TEXT) {
              listener.onText(String(bytes, StandardCharsets.UTF_8))
            } else {
              listener.onBinary(bytes)
            }
          }
        }
        OP_CLOSE -> {
          runCatching { sendFrame(OP_CLOSE, payload.copyOf(minOf(payload.size, 2))) }
          return "closed by server"
        }
        OP_PING -> sendFrame(OP_PONG, payload)
        else -> Unit
      }
    }
  }

  fun sendText(text: String) = sendFrame(OP_TEXT, text.toByteArray(StandardCharsets.UTF_8))

  fun sendBinary(bytes: ByteArray) = sendFrame(OP_BINARY, bytes)

  private fun sendFrame(opcode: Int, payload: ByteArray) {
    val out = output ?: throw IOException("socket is not open")
    val mask = ByteArray(4).also(random::nextBytes)
    val frame = ByteArrayOutputStream(payload.size + 14)
    frame.write(0x80 or opcode)
    when {
      payload.size < 126 -> frame.write(0x80 or payload.size)
      payload.size <= 0xFFFF -> {
        frame.write(0x80 or 126)
        frame.write(payload.size ushr 8)
        frame.write(payload.size and 0xFF)
      }
      else -> {
        frame.write(0x80 or 127)
        for (shift in 56 downTo 0 step 8) frame.write(((payload.size.toLong() ushr shift) and 0xFF).toInt())
      }
    }
    frame.write(mask)
    for (i in payload.indices) frame.write(payload[i].toInt() xor mask[i % 4].toInt())
    synchronized(writeLock) {
      out.write(frame.toByteArray())
      out.flush()
    }
  }

  fun close() {
    if (closed) return
    closed = true
    runCatching { sendFrame(OP_CLOSE, byteArrayOf(0x03, 0xE8.toByte())) }
    runCatching { socket?.close() }
  }

  companion object {
    const val OP_CONTINUATION = 0
    const val OP_TEXT = 1
    const val OP_BINARY = 2
    const val OP_CLOSE = 8
    const val OP_PING = 9
    const val OP_PONG = 10
    const val MAX_MESSAGE_BYTES = 64L * 1024 * 1024
    private const val CONNECT_TIMEOUT_MS = 30_000
    private const val GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    fun acceptFor(key: String): String = Rfc4648Base64.encode(
      MessageDigest.getInstance("SHA-1").digest((key + GUID).toByteArray(StandardCharsets.UTF_8)),
    )

    fun readLine(input: InputStream): String {
      val line = ByteArrayOutputStream()
      while (true) {
        val byte = input.read()
        if (byte < 0) throw IOException("connection closed during handshake")
        if (byte == '\n'.code) break
        if (byte != '\r'.code) line.write(byte)
        if (line.size() > 8192) throw IOException("header line too long")
      }
      return String(line.toByteArray(), StandardCharsets.UTF_8)
    }
  }
}

/**
 * A socket and its writer. The writer sends the frames of the socket one at a time, in the order
 * that the runtime asked for them, so a Socket.IO `451-` text header always leaves before its
 * binary attachment. The writer never blocks the host call loop.
 */
class OrderedSocket(private val socket: MiniWebSocket) {
  private val writer: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
    Thread(runnable, "affine-cloud-socket-writer").apply { isDaemon = true }
  }

  fun sendText(text: String) = submit { socket.sendText(text) }

  fun sendBinary(bytes: ByteArray) = submit { socket.sendBinary(bytes) }

  /** Close after the frames that are already queued. */
  fun close() {
    if (runCatching { writer.execute(socket::close) }.isFailure) socket.close()
    writer.shutdown()
  }

  /** Stop the writer of a socket that is already closed, and drop its queued frames. */
  fun shutdown() {
    writer.shutdownNow()
  }

  val isShutdown: Boolean
    get() = writer.isShutdown

  private fun submit(send: () -> Unit) {
    runCatching {
      writer.execute {
        try {
          send()
        } catch (_: IOException) {
          socket.close()
        }
      }
    }
  }
}

/**
 * Runs the host calls of the Rust cloud runtime (`src/cloud/`): Keystore seal and open for
 * `AndroidCredentialVault`, `HttpURLConnection` requests with binary bodies, and WebSocket
 * sockets. It also opens the sign-in page that the runtime asks for in a Custom Tab
 * (`openBrowser`) and passes `affine://authentication` callbacks back without logging them.
 * Rust `AuthCoordinator` owns every sign-in and refresh; this class never reads a token.
 */
class CloudHostBridge private constructor(
  private val handle: Long,
  private val cipher: AuthTokenCipher,
  private val openBrowser: (String) -> Unit,
  private val onEvent: (type: String, json: String) -> Unit,
) {
  private val sockets = ConcurrentHashMap<Long, OrderedSocket>()
  private val io: ExecutorService = Executors.newCachedThreadPool { runnable ->
    Thread(runnable, "affine-cloud-io").apply { isDaemon = true }
  }
  private val loop = Thread(::runLoop, "affine-cloud-host").apply { isDaemon = true }
  private val ticker: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor { runnable ->
    Thread(runnable, "affine-cloud-tick").apply { isDaemon = true }
  }
  private val tickLock = Any()
  private var ticks: ScheduledFuture<*>? = null

  fun restore(): Boolean = NativeBridge.nativeCloudRestore(handle, nowMs())

  fun startOAuth(origin: String, provider: String): Boolean =
    NativeBridge.nativeCloudStartOAuth(handle, origin, provider, nowMs())

  /** `action`: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic link, 6 cancel. */
  fun signIn(origin: String, action: Int, text: String?): Boolean =
    NativeBridge.nativeCloudSignIn(handle, origin, action, text, nowMs())

  /** Pass an `affine://authentication` callback to Rust. Returns `false` for any other URL. */
  fun handleOpenUrl(url: String): Boolean =
    isAuthCallback(url) && NativeBridge.nativeCloudOpenUrl(handle, url, nowMs())

  fun refresh(origin: String, userId: String): Boolean =
    NativeBridge.nativeCloudRefresh(handle, origin, userId, nowMs())

  /** `choice`: 0 none, 1 wait until synced, 2 save a local copy, 3 discard unsynced changes. */
  fun signOut(origin: String, userId: String, pendingUnsynced: Long, choice: Int): Boolean =
    NativeBridge.nativeCloudSignOut(handle, origin, userId, pendingUnsynced, choice, nowMs())

  /** Finish a sign-out after the shell stored the local copy that `saveLocalCopy` asked for. */
  fun completeLocalCopySignOut(origin: String, userId: String): Boolean =
    NativeBridge.nativeCloudCompleteLocalCopySignOut(handle, origin, userId, nowMs())

  fun connectWorkspace(origin: String, userId: String, workspaceId: String): Boolean =
    NativeBridge.nativeCloudConnectWorkspace(handle, origin, userId, workspaceId, nowMs())

  fun disconnectWorkspace(origin: String, userId: String, workspaceId: String): Boolean =
    NativeBridge.nativeCloudDisconnectWorkspace(handle, origin, userId, workspaceId, nowMs())

  /** Advance heartbeats, timeouts, and the reconnect backoff of the connected workspaces. */
  fun tick(): Boolean = NativeBridge.nativeCloudTick(handle, nowMs())

  /** Run [tick] once a second while `count` workspaces are connected, and stop at zero. */
  private fun updateTicks(count: Int) {
    synchronized(tickLock) {
      if (count == 0) {
        ticks?.cancel(false)
        ticks = null
      } else if (ticks == null) {
        ticks = ticker.scheduleWithFixedDelay({ tick() }, 1, 1, TimeUnit.SECONDS)
      }
    }
  }

  /** Stop the runtime. The host thread frees it after the last call. */
  fun close() {
    updateTicks(0)
    NativeBridge.nativeCloudClose(handle)
  }

  /** Wait until the host thread has freed the runtime. */
  fun join() {
    loop.join()
  }

  private fun runLoop() {
    while (true) {
      val call = NativeBridge.nativeCloudNextCall(handle)
      if (call == 0L) break
      try {
        dispatch(call)
      } finally {
        NativeBridge.nativeCloudCallRelease(handle, call)
      }
    }
    sockets.values.forEach(OrderedSocket::close)
    sockets.clear()
    updateTicks(0)
    ticker.shutdown()
    io.shutdown()
    NativeBridge.nativeCloudDestroy(handle)
  }

  private fun text(call: Long, field: Int): String = NativeBridge.nativeCloudCallText(handle, call, field) ?: ""

  private fun dispatch(call: Long) {
    when (NativeBridge.nativeCloudCallKind(handle, call)) {
      CALL_SEAL -> {
        val (status, envelope) = cipher.seal(text(call, FIELD_ENDPOINT), NativeBridge.nativeCloudCallBody(handle, call) ?: ByteArray(0))
        NativeBridge.nativeCloudComplete(handle, call, status.toLong(), null, envelope)
      }
      CALL_OPEN -> {
        val (status, body) = when (val result = cipher.open(text(call, FIELD_ENDPOINT), text(call, FIELD_ENVELOPE))) {
          is OpenResult.Plaintext -> AuthTokenCipher.KEYSTORE_OK to result.text.toByteArray(StandardCharsets.UTF_8)
          OpenResult.Corrupt -> AuthTokenCipher.KEYSTORE_CORRUPT to ByteArray(0)
          OpenResult.Unavailable -> AuthTokenCipher.KEYSTORE_UNAVAILABLE to ByteArray(0)
        }
        NativeBridge.nativeCloudComplete(handle, call, status.toLong(), null, body)
      }
      CALL_HTTP -> {
        val method = text(call, FIELD_METHOD)
        val url = text(call, FIELD_URL)
        val headers = parseHeaders(text(call, FIELD_HEADERS))
        val body = NativeBridge.nativeCloudCallBody(handle, call)
        io.execute {
          val (status, responseHeaders, response) = http(method, url, headers, body)
          NativeBridge.nativeCloudComplete(handle, call, status, responseHeaders, response)
        }
      }
      CALL_WS_OPEN -> {
        val connection = NativeBridge.nativeCloudCallConnection(handle, call)
        val url = runCatching { URI(text(call, FIELD_URL)) }.getOrNull()
        if (url == null) {
          socketEvent(connection, SOCKET_CLOSED, "invalid socket URL".toByteArray())
          return
        }
        val socket = MiniWebSocket(url, parseHeaders(text(call, FIELD_HEADERS)), object : MiniWebSocket.Listener {
          override fun onOpen() = socketEvent(connection, SOCKET_OPENED, null)
          override fun onText(text: String) = socketEvent(connection, SOCKET_TEXT, text.toByteArray(StandardCharsets.UTF_8))
          override fun onBinary(bytes: ByteArray) = socketEvent(connection, SOCKET_BINARY, bytes)
          override fun onClosed(reason: String) {
            sockets.remove(connection)?.shutdown()
            socketEvent(connection, SOCKET_CLOSED, reason.toByteArray(StandardCharsets.UTF_8))
          }
        })
        sockets[connection] = OrderedSocket(socket)
        io.execute(socket::run)
      }
      CALL_WS_TEXT, CALL_WS_BINARY -> {
        val connection = NativeBridge.nativeCloudCallConnection(handle, call)
        val binary = NativeBridge.nativeCloudCallKind(handle, call) == CALL_WS_BINARY
        val body = NativeBridge.nativeCloudCallBody(handle, call) ?: ByteArray(0)
        val socket = sockets[connection] ?: return
        if (binary) socket.sendBinary(body) else socket.sendText(String(body, StandardCharsets.UTF_8))
      }
      CALL_WS_CLOSE -> sockets.remove(NativeBridge.nativeCloudCallConnection(handle, call))?.close()
      CALL_EVENT -> {
        val json = String(NativeBridge.nativeCloudCallBody(handle, call) ?: ByteArray(0), StandardCharsets.UTF_8)
        val type = NativeBridge.nativeExtractJsonStringField(json, "type") ?: return
        if (type == "authorize") {
          NativeBridge.nativeExtractJsonStringField(json, "url")?.let(openBrowser)
        }
        if (type == "syncPeers") {
          updateTicks(peerCount(json))
        }
        onEvent(type, json)
      }
      else -> Unit
    }
  }

  private fun socketEvent(connection: Long, kind: Int, data: ByteArray?) {
    NativeBridge.nativeCloudSocketEvent(handle, connection, kind, data, nowMs())
  }

  companion object {
    const val CALL_SEAL = 1
    const val CALL_HTTP = 2
    const val CALL_WS_OPEN = 3
    const val CALL_WS_TEXT = 4
    const val CALL_WS_BINARY = 5
    const val CALL_WS_CLOSE = 6
    const val CALL_EVENT = 7
    const val CALL_OPEN = 8
    const val FIELD_ENDPOINT = 0
    const val FIELD_METHOD = 1
    const val FIELD_URL = 2
    const val FIELD_HEADERS = 3
    const val FIELD_ENVELOPE = 4
    const val SOCKET_OPENED = 1
    const val SOCKET_TEXT = 2
    const val SOCKET_BINARY = 3
    const val SOCKET_CLOSED = 4

    /** Start the runtime and its host thread. Returns `null` when Rust cannot start it. */
    fun start(
      filesDir: String,
      installationId: String,
      deviceName: String?,
      cipher: AuthTokenCipher,
      openBrowser: (String) -> Unit,
      onEvent: (type: String, json: String) -> Unit,
    ): CloudHostBridge? {
      val handle = NativeBridge.nativeCloudCreate(filesDir, installationId, deviceName)
      if (handle == 0L) return null
      return CloudHostBridge(handle, cipher, openBrowser, onEvent).also { it.loop.start() }
    }

    fun nowMs(): Long = System.currentTimeMillis()

    /** The `count` of a `syncPeers` event. */
    fun peerCount(json: String): Int =
      Regex("\"count\"\\s*:\\s*(\\d+)").find(json)?.groupValues?.get(1)?.toIntOrNull() ?: 0

    /** Whether `url` is an `affine://authentication` callback. Uses `java.net.URI` only. */
    fun isAuthCallback(url: String): Boolean = runCatching {
      val uri = URI(url)
      uri.scheme.equals("affine", ignoreCase = true) && uri.host.equals("authentication", ignoreCase = true)
    }.getOrDefault(false)

    fun parseHeaders(text: String): List<Pair<String, String>> = text.lines().mapNotNull { line ->
      val colon = line.indexOf(':')
      if (colon <= 0) null else line.substring(0, colon).trim() to line.substring(colon + 1).trim()
    }

    /** Send one request without redirects or cookies. A transport failure answers `-1`. */
    fun http(
      method: String,
      url: String,
      headers: List<Pair<String, String>>,
      body: ByteArray?,
    ): Triple<Long, String, ByteArray> = try {
      val connection = URL(url).openConnection() as HttpURLConnection
      try {
        connection.instanceFollowRedirects = false
        connection.useCaches = false
        connection.connectTimeout = 30_000
        connection.readTimeout = 60_000
        connection.requestMethod = method
        for ((name, value) in headers) connection.setRequestProperty(name, value)
        if (body != null) {
          connection.doOutput = true
          connection.setFixedLengthStreamingMode(body.size)
          connection.outputStream.use { it.write(body) }
        }
        val status = connection.responseCode
        val stream = if (status >= 400) connection.errorStream else connection.inputStream
        val response = stream?.use { it.readBytes() } ?: ByteArray(0)
        val responseHeaders = connection.headerFields.entries
          .filter { it.key != null }
          .joinToString("") { (name, values) -> values.joinToString("") { "$name: $it\n" } }
        Triple(status.toLong(), responseHeaders, response)
      } finally {
        connection.disconnect()
      }
    } catch (_: IOException) {
      Triple(-1L, "", ByteArray(0))
    }
  }
}
