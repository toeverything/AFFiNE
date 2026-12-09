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
import java.net.SocketTimeoutException
import java.net.URI
import java.net.URL
import java.nio.charset.StandardCharsets
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.MessageDigest
import java.security.ProviderException
import java.security.SecureRandom
import java.util.UUID
import java.util.concurrent.CancellationException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutionException
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.FutureTask
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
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
    val (iv, ciphertext) = try {
      Rfc4648Base64.decode(parts[1]) to Rfc4648Base64.decode(parts[2])
    } catch (_: IllegalArgumentException) {
      return OpenResult.Corrupt
    }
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
  private val handshakeTimeoutMs: Int = CONNECT_TIMEOUT_MS,
) {
  interface Listener {
    fun onOpen()
    fun onText(text: String)
    fun onBinary(bytes: ByteArray)
    fun onClosed(reason: String)
  }

  private val random = SecureRandom()
  private val writeLock = Any()
  private val stateLock = Any()
  private var socket: Socket? = null
  private var upgrade: FutureTask<Pair<DataInputStream, OutputStream>>? = null
  private var started = false
  private var closed = false
  @Volatile private var output: OutputStream? = null

  /** Connect and read frames until the socket closes. Blocks the calling thread. */
  fun run() {
    val task = synchronized(stateLock) {
      if (started) return
      started = true
      FutureTask(::handshake).also {
        if (closed) it.cancel(false) else upgrade = it
      }
    }
    val reason = try {
      // A total timeout also covers DNS and I/O that has no socket timeout.
      if (!task.isCancelled) {
        Thread(task, "affine-cloud-upgrade").apply { isDaemon = true; start() }
      }
      val (input, out) = task.get(handshakeTimeoutMs.toLong(), TimeUnit.MILLISECONDS)
      synchronized(stateLock) {
        if (closed) throw CancellationException()
        upgrade = null
        output = out
      }
      listener.onOpen()
      readFrames(input)
    } catch (_: TimeoutException) {
      "WebSocket handshake timed out"
    } catch (_: CancellationException) {
      "WebSocket closed"
    } catch (error: ExecutionException) {
      val cause = error.cause
      if (cause is Error) throw cause
      if (cause is SocketTimeoutException) "WebSocket handshake timed out" else cause?.message ?: "socket error"
    } catch (_: InterruptedException) {
      Thread.currentThread().interrupt()
      "WebSocket interrupted"
    } catch (error: Exception) {
      error.message ?: "socket error"
    } finally {
      close()
    }
    listener.onClosed(reason)
  }

  private fun handshake(): Pair<DataInputStream, OutputStream> {
    val secure = url.scheme.equals("wss", ignoreCase = true)
    val host = url.host?.removePrefix("[")?.removeSuffix("]") ?: throw IOException("missing host")
    val port = if (url.port > 0) url.port else if (secure) 443 else 80
    val raw = if (secure) SSLSocketFactory.getDefault().createSocket() as SSLSocket else Socket()
    synchronized(stateLock) {
      if (closed) {
        raw.close()
        throw CancellationException()
      }
      socket = raw
    }
    val idleReadTimeout = raw.soTimeout
    raw.soTimeout = handshakeTimeoutMs
    raw.connect(InetSocketAddress(host, port), handshakeTimeoutMs)
    if (raw is SSLSocket) {
      raw.startHandshake()
      if (!HttpsURLConnection.getDefaultHostnameVerifier().verify(host, raw.session)) {
        throw IOException("certificate does not match the host")
      }
    }
    val out = raw.getOutputStream()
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
    out.write(request.toString().toByteArray(StandardCharsets.UTF_8))
    out.flush()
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
    raw.soTimeout = idleReadTimeout
    return input to out
  }

  private fun readFrames(input: DataInputStream): String {
    val message = ByteArrayOutputStream()
    var messageOpcode = 0
    while (true) {
      val b0 = input.read()
      if (b0 < 0) return "end of stream"
      val b1 = input.readUnsignedByte()
      val opcode = b0 and 0x0F
      if (opcode == OP_CONTINUATION && messageOpcode == 0) throw IOException("unexpected WebSocket continuation")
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
            messageOpcode = 0
          }
        }
        OP_CLOSE -> {
          try {
            sendFrame(OP_CLOSE, payload.copyOf(minOf(payload.size, 2)))
          } catch (_: IOException) {
          }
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
    val frame = maskedFrame(opcode, payload, mask)
    synchronized(writeLock) {
      out.write(frame)
      out.flush()
    }
  }

  internal fun closeAfterWrites() {
    try {
      if (output != null) sendFrame(OP_CLOSE, byteArrayOf(0x03, 0xE8.toByte()))
    } catch (_: IOException) {
    } finally {
      close()
    }
  }

  fun close() {
    val raw = synchronized(stateLock) {
      if (closed) return
      closed = true
      upgrade?.cancel(true)
      upgrade = null
      output = null
      socket.also { socket = null }
    }
    try {
      raw?.close()
    } catch (_: IOException) {
    }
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

    internal fun maskedFrame(opcode: Int, payload: ByteArray, mask: ByteArray): ByteArray {
      val size = payload.size
      val extendedLength = when {
        size < 126 -> 0
        size <= 0xFFFF -> 2
        else -> 8
      }
      val maskOffset = 2 + extendedLength
      val payloadOffset = maskOffset + mask.size
      val frame = ByteArray(payloadOffset + size)
      frame[0] = (0x80 or opcode).toByte()
      frame[1] = (0x80 or when (extendedLength) {
        0 -> size
        2 -> 126
        else -> 127
      }).toByte()
      for (i in 0 until extendedLength) {
        frame[maskOffset - 1 - i] = (size.toLong() ushr (8 * i)).toByte()
      }
      mask.copyInto(frame, maskOffset)
      for (i in payload.indices) {
        frame[payloadOffset + i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
      }
      return frame
    }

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
    if (writer.isShutdown) return
    try {
      writer.execute(socket::closeAfterWrites)
    } catch (_: RejectedExecutionException) {
      socket.close()
    } finally {
      writer.shutdown()
    }
  }

  /** Close the socket and stop its writer. */
  fun shutdown() {
    socket.close()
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
 * Tracks one active Custom Tab OAuth launch `(origin, attempt)` so dismissing the browser or
 * failing `startActivity` cancels the waiting sign-in attempt without affecting callbacks or
 * newer attempts.
 */
class CustomTabAuthTracker {
  data class PendingAuth(val origin: String, val attempt: Long)

  private var pending: PendingAuth? = null

  @Synchronized
  fun begin(origin: String, attempt: Long) {
    pending = PendingAuth(origin, attempt)
  }

  @Synchronized
  fun onCallbackForwarded() {
    pending = null
  }

  @Synchronized
  fun onEvent(type: String, step: String?, attempt: Long?) {
    val active = pending ?: return
    if (attempt != null && attempt != active.attempt) return
    val terminal = type == "signedIn"
      || type == "error"
      || (type == "signInStep" && step != null && step != "waiting_oauth")
    if (terminal) {
      pending = null
    }
  }

  @Synchronized
  fun consumeCancelOrigin(currentAttempt: () -> Long, expectedAttempt: Long? = null): String? {
    val active = pending ?: return null
    if (expectedAttempt != null && active.attempt != expectedAttempt) return null
    if (currentAttempt() != active.attempt) {
      pending = null
      return null
    }
    pending = null
    return active.origin
  }

  @Synchronized
  fun hasPending(): Boolean = pending != null
}

/**
 * Runs the host calls of the Rust cloud runtime (`src/cloud/`): Keystore seal and open for
 * `AndroidCredentialVault`, `HttpURLConnection` requests with binary bodies, and WebSocket
 * sockets. It also opens the sign-in page that the runtime asks for in a Custom Tab
 * (`openBrowser`) and passes `affine://authentication` callbacks back without logging them.
 * `openBrowser` gets the page URL and a check that it calls right before the page opens: the
 * check fails once a later sign-in step (an OAuth start, an email, or a cancel) replaced the
 * attempt of the page.
 * Rust `AuthCoordinator` owns every sign-in and refresh; this class never reads a token.
 */
class CloudHostBridge private constructor(
  private val handle: Long,
  private val cipher: AuthTokenCipher,
  private val openBrowser: (url: String, current: () -> Boolean) -> Unit,
  private val onEvent: (type: String, json: String) -> Unit,
  private val openAuthorize: ((url: String, origin: String?, attempt: Long?, current: () -> Boolean) -> Unit)? = null,
) {
  private val sockets = ConcurrentHashMap<Long, OrderedSocket>()
  private val streams = ConcurrentHashMap<Long, ActiveStream>()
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

  /** The current sign-in attempt of Rust, or `-1` after the runtime was freed. */
  fun currentAuthAttempt(): Long = NativeBridge.nativeCloudAuthAttempt(handle)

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
    try {
      while (true) {
        val call = NativeBridge.nativeCloudNextCall(handle)
        if (call == 0L) break
        try {
          dispatch(call)
        } finally {
          NativeBridge.nativeCloudCallRelease(handle, call)
        }
      }
    } finally {
      NativeBridge.nativeCloudClose(handle)
      sockets.values.forEach(OrderedSocket::shutdown)
      sockets.clear()
      streams.values.forEach(ActiveStream::cancel)
      streams.clear()
      updateTicks(0)
      ticker.shutdown()
      io.shutdown()
      NativeBridge.nativeCloudDestroy(handle)
    }
  }

  private fun text(call: Long, field: Int): String = NativeBridge.nativeCloudCallText(handle, call, field) ?: ""

  private inline fun completeKeystore(call: Long, result: () -> Pair<Int, ByteArray>) {
    val (status, body) = try {
      result()
    } catch (_: Exception) {
      AuthTokenCipher.KEYSTORE_UNAVAILABLE to ByteArray(0)
    }
    NativeBridge.nativeCloudComplete(handle, call, status.toLong(), null, body)
  }

  private fun dispatch(call: Long) {
    when (NativeBridge.nativeCloudCallKind(handle, call)) {
      CALL_SEAL -> completeKeystore(call) {
        val plaintext = checkNotNull(NativeBridge.nativeCloudCallBody(handle, call))
        cipher.seal(text(call, FIELD_ENDPOINT), plaintext)
      }
      CALL_OPEN -> completeKeystore(call) {
        when (val result = cipher.open(text(call, FIELD_ENDPOINT), text(call, FIELD_ENVELOPE))) {
          is OpenResult.Plaintext -> AuthTokenCipher.KEYSTORE_OK to result.text.toByteArray(StandardCharsets.UTF_8)
          OpenResult.Corrupt -> AuthTokenCipher.KEYSTORE_CORRUPT to ByteArray(0)
          OpenResult.Unavailable -> AuthTokenCipher.KEYSTORE_UNAVAILABLE to ByteArray(0)
        }
      }
      CALL_HTTP -> {
        try {
          val method = text(call, FIELD_METHOD)
          val url = text(call, FIELD_URL)
          val headers = parseHeaders(text(call, FIELD_HEADERS))
          val body = NativeBridge.nativeCloudCallBody(handle, call)
          io.execute {
            val (status, responseHeaders, response) = http(method, url, headers, body)
            NativeBridge.nativeCloudComplete(handle, call, status, responseHeaders, response)
          }
        } catch (_: Exception) {
          NativeBridge.nativeCloudComplete(handle, call, HTTP_TRANSPORT_FAILURE, null, ByteArray(0))
        }
      }
      CALL_HTTP_STREAM_OPEN -> {
        val streamId = NativeBridge.nativeCloudCallConnection(handle, call)
        try {
          val method = text(call, FIELD_METHOD)
          val url = text(call, FIELD_URL)
          val headers = parseHeaders(text(call, FIELD_HEADERS))
          val body = NativeBridge.nativeCloudCallBody(handle, call)
          val active = ActiveStream()
          streams[streamId] = active
          io.execute {
            runHttpStream(streamId, active, method, url, headers, body)
          }
        } catch (_: Exception) {
          streams.remove(streamId)?.cancel()
          NativeBridge.nativeCloudStreamEnd(handle, streamId, false)
        }
      }
      CALL_HTTP_STREAM_CANCEL -> {
        val streamId = NativeBridge.nativeCloudCallConnection(handle, call)
        streams.remove(streamId)?.cancel()
      }
      CALL_HTTP_STREAM_RESUME -> {
        val streamId = NativeBridge.nativeCloudCallConnection(handle, call)
        streams[streamId]?.resume()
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
      CALL_WS_CLOSE -> sockets[NativeBridge.nativeCloudCallConnection(handle, call)]?.close()
      CALL_EVENT -> {
        val json = String(NativeBridge.nativeCloudCallBody(handle, call) ?: ByteArray(0), StandardCharsets.UTF_8)
        val type = NativeBridge.nativeExtractJsonStringField(json, "type") ?: return
        if (type == "authorize") {
          val attempt = authAttempt(json)
          val origin = NativeBridge.nativeExtractJsonStringField(json, "origin")
          NativeBridge.nativeExtractJsonStringField(json, "url")?.let { url ->
            val current = { attempt == null || attempt == currentAuthAttempt() }
            if (openAuthorize != null) {
              openAuthorize.invoke(url, origin, attempt, current)
            } else {
              openBrowser(url, current)
            }
          }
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

  private class ActiveStream {
    private val lock = Object()
    private var cancelled = false
    private var paused = false
    private var resumeEpoch = 0
    private var connection: HttpURLConnection? = null

    fun attach(conn: HttpURLConnection): Boolean = synchronized(lock) {
      if (cancelled) {
        conn.disconnect()
        false
      } else {
        connection = conn
        true
      }
    }

    fun isCancelled(): Boolean = synchronized(lock) { cancelled }

    fun resumeEpoch(): Int = synchronized(lock) { resumeEpoch }

    fun pauseAndWait(epochBeforeChunk: Int): Boolean = synchronized(lock) {
      if (resumeEpoch != epochBeforeChunk) return !cancelled
      paused = true
      while (paused && !cancelled) {
        try {
          lock.wait()
        } catch (_: InterruptedException) {
          cancelled = true
          break
        }
      }
      !cancelled
    }

    fun resume() = synchronized(lock) {
      resumeEpoch += 1
      paused = false
      lock.notifyAll()
    }

    fun cancel() {
      val conn = synchronized(lock) {
        cancelled = true
        paused = false
        lock.notifyAll()
        val current = connection
        connection = null
        current
      }
      runCatching { conn?.disconnect() }
    }
  }

  private fun runHttpStream(
    streamId: Long,
    active: ActiveStream,
    method: String,
    url: String,
    headers: List<Pair<String, String>>,
    body: ByteArray?,
  ) {
    var conn: HttpURLConnection? = null
    try {
      val connection = URL(url).openConnection() as HttpURLConnection
      conn = connection
      connection.instanceFollowRedirects = false
      connection.useCaches = false
      connection.connectTimeout = 30_000
      connection.readTimeout = 0
      connection.requestMethod = method
      for ((name, value) in headers) connection.setRequestProperty(name, value)
      if (!active.attach(connection)) return
      if (body != null) {
        connection.doOutput = true
        connection.setFixedLengthStreamingMode(body.size)
        connection.outputStream.use { it.write(body) }
      }
      val status = connection.responseCode
      val responseHeaders = connection.headerFields.entries
        .filter { it.key != null }
        .joinToString("") { (name, values) -> values.joinToString("") { "$name: $it\n" } }
      if (!NativeBridge.nativeCloudStreamHead(handle, streamId, status.toLong(), responseHeaders)) {
        return
      }
      val stream = if (status >= 400) connection.errorStream else connection.inputStream
      if (stream != null) {
        stream.use { input ->
          val buffer = ByteArray(8192)
          while (!active.isCancelled()) {
            val count = input.read(buffer)
            if (count < 0) break
            if (count == 0) continue
            val chunk = if (count == buffer.size) buffer.copyOf() else buffer.copyOf(count)
            val epoch = active.resumeEpoch()
            val flow = NativeBridge.nativeCloudStreamChunk(handle, streamId, chunk)
            if (flow < 0) return
            if (flow == 1 && !active.pauseAndWait(epoch)) return
          }
        }
      }
      if (!active.isCancelled()) {
        NativeBridge.nativeCloudStreamEnd(handle, streamId, true)
      }
    } catch (_: Exception) {
      if (!active.isCancelled()) {
        NativeBridge.nativeCloudStreamEnd(handle, streamId, false)
      }
    } finally {
      streams.remove(streamId, active)
      runCatching { conn?.disconnect() }
    }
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
    const val CALL_HTTP_STREAM_OPEN = 9
    const val CALL_HTTP_STREAM_CANCEL = 10
    const val CALL_HTTP_STREAM_RESUME = 11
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
      openBrowser: (url: String, current: () -> Boolean) -> Unit,
      onEvent: (type: String, json: String) -> Unit,
      openAuthorize: ((url: String, origin: String?, attempt: Long?, current: () -> Boolean) -> Unit)? = null,
    ): CloudHostBridge? {
      val handle = NativeBridge.nativeCloudCreate(filesDir, installationId, deviceName)
      if (handle == 0L) return null
      return CloudHostBridge(handle, cipher, openBrowser, onEvent, openAuthorize).also { it.loop.start() }
    }

    fun nowMs(): Long = System.currentTimeMillis()

    /** The sign-in `attempt` of an `authorize` event, or `null` for an event without one. */
    fun authAttempt(json: String): Long? =
      Regex("\"attempt\"\\s*:\\s*(\\d+)").find(json)?.groupValues?.get(1)?.toLongOrNull()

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

    internal const val HTTP_TRANSPORT_FAILURE = -1L
    internal const val HTTP_BODY_TOO_LARGE = -2L
    internal const val MAX_HTTP_BODY_BYTES = 64 * 1024 * 1024

    private class HttpBodyTooLarge : IOException()

    private fun readHttpBody(stream: InputStream): ByteArray {
      val buffer = ByteArray(8192)
      val bytes = ByteArrayOutputStream(buffer.size)
      while (true) {
        val remaining = MAX_HTTP_BODY_BYTES - bytes.size()
        val count = stream.read(buffer, 0, minOf(buffer.size, remaining + 1))
        if (count < 0) return bytes.toByteArray()
        if (count > remaining) throw HttpBodyTooLarge()
        bytes.write(buffer, 0, count)
      }
    }

    /** Send one request without redirects or cookies. Negative statuses report transport failures. */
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
        val response = stream?.use(::readHttpBody) ?: ByteArray(0)
        val responseHeaders = connection.headerFields.entries
          .filter { it.key != null }
          .joinToString("") { (name, values) -> values.joinToString("") { "$name: $it\n" } }
        Triple(status.toLong(), responseHeaders, response)
      } finally {
        connection.disconnect()
      }
    } catch (_: HttpBodyTooLarge) {
      Triple(HTTP_BODY_TOO_LARGE, "", ByteArray(0))
    } catch (_: Exception) {
      Triple(HTTP_TRANSPORT_FAILURE, "", ByteArray(0))
    }
  }
}
