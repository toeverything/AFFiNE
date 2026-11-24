package app.affine.pro.host

import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.util.UUID
import android.app.Activity
import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.pdf.PdfDocument
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import java.io.FileNotFoundException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import org.json.JSONObject

/**
 * Durable `<filesDir>/share-inbox/` queue written by [ShareReceiverActivity] and drained by
 * [MainActivity] after `AndroidBootstrapCoordinator` mounts local SQLite workspaces.
 *
 * Uses pure `java.io` length-prefixed binary manifests (`AFSH` v3, reads v1 and v2) so both Android ART and
 * standalone JVM parity tests (`kotlin -cp ...:android.jar`) execute identical persistence,
 * quarantine, and SQLite-receipt-gated deletion logic without stubbed `android.*` / `org.json.*` classes.
 */
class ShareDiskInbox(
  private val inboxDir: File,
) {
  companion object {
    const val DEFAULT_DIR_NAME: String = "share-inbox"
    const val INVALID_DIR_NAME: String = "invalid"
    const val MAX_INGEST_ATTEMPTS: Int = 3
    const val MAX_BATCH_ITEMS: Int = 256
    const val MAX_PENDING_BATCHES: Int = 64
    const val MAX_TOTAL_INBOX_BYTES: Long = 128L * 1024L * 1024L
    const val MAX_INVALID_QUARANTINE_BYTES: Long = 80L * 1024L * 1024L
    const val ORPHAN_SWEEP_AGE_MS: Long = 60_000L
    private const val MAX_MANIFEST_STRING_BYTES: Int = 16 * 1024 * 1024
    private const val MANIFEST_MAGIC: Int = 0x41465348 // "AFSH"
    private const val MANIFEST_VERSION_LEGACY: Int = 1
    private const val MANIFEST_VERSION: Int = 3
    private val inboxLocks = java.util.concurrent.ConcurrentHashMap<String, Any>()

    private fun lockFor(dir: File): Any {
      val key = runCatching { dir.canonicalPath }.getOrElse { dir.absolutePath }
      return inboxLocks.computeIfAbsent(key) { Any() }
    }
  }

  data class PersistedShareItem(
    val id: String,
    val kind: Int,
    val title: String,
    val content: String,
    val mimeType: String,
    val attachmentFileName: String?,
  )

  data class PersistedShareBatch(
    val batchId: String,
    val createdAtMs: Long,
    val items: List<PersistedShareItem>,
    val scope: String?,
  )

  enum class ShareRejectReason {
    NONE,
    UNSUPPORTED_PAYLOAD,
    STREAM_UNREADABLE,
    OVERSIZE_ITEM,
    BATCH_LIMIT_EXCEEDED,
    QUOTA_EXCEEDED,
    STORAGE_UNAVAILABLE,
  }

  data class WriteBatchResult(
    val batch: PersistedShareBatch?,
    val skippedCount: Int,
    val rejectReason: ShareRejectReason = ShareRejectReason.NONE,
  )

  val invalidDir: File
    get() = File(inboxDir, INVALID_DIR_NAME)

  private fun sanitizeId(raw: String): String {
    val sb = StringBuilder(raw.length)
    for (ch in raw) {
      if (ch.isLetterOrDigit() || ch == '-' || ch == '_') {
        sb.append(ch)
      } else {
        sb.append('_')
      }
    }
    return if (sb.isEmpty()) UUID.randomUUID().toString() else sb.toString()
  }

  private fun safeChildFile(fileName: String): File? {
    val trimmed = fileName.trim()
    if (trimmed.isEmpty() || trimmed.contains('/') || trimmed.contains('\\') || trimmed == "." || trimmed == "..") {
      return null
    }
    val candidate = File(inboxDir, trimmed)
    val baseCanon = runCatching { inboxDir.canonicalPath }.getOrNull() ?: return null
    val candCanon = runCatching { candidate.canonicalPath }.getOrNull() ?: return null
    return if (candCanon.startsWith("$baseCanon${File.separator}")) candidate else null
  }

  private fun moveFileIntoDir(src: File, destDir: File) {
    if (!src.isFile) return
    if (!destDir.exists() && !destDir.mkdirs()) return
    val dest = File(destDir, src.name)
    if (!src.renameTo(dest)) {
      runCatching {
        src.copyTo(dest, overwrite = true)
        src.delete()
      }
    }
  }

  private fun writeLengthPrefixedUtf8(out: DataOutputStream, value: String) {
    val utf8 = value.toByteArray(Charsets.UTF_8)
    if (utf8.size > MAX_MANIFEST_STRING_BYTES) {
      throw IllegalArgumentException("manifest string exceeds $MAX_MANIFEST_STRING_BYTES bytes")
    }
    out.writeInt(utf8.size)
    out.write(utf8)
  }

  private fun readLengthPrefixedUtf8(input: DataInputStream): String {
    val len = input.readInt()
    if (len < 0 || len > MAX_MANIFEST_STRING_BYTES) {
      throw IllegalArgumentException("invalid manifest string length: $len")
    }
    val buf = ByteArray(len)
    input.readFully(buf)
    return String(buf, Charsets.UTF_8)
  }

  private fun quarantineGroupKey(fileName: String): String = when {
    fileName.endsWith(".manifest") -> fileName.removeSuffix(".manifest")
    fileName.contains("-att-") -> fileName.substringBeforeLast("-att-")
    else -> fileName
  }

  private fun sortedQuarantineGroupsLocked(): List<Pair<List<File>, Long>> {
    val dir = invalidDir
    if (!dir.isDirectory) return emptyList()
    val files = dir.listFiles { f -> f.isFile } ?: return emptyList()
    return files.groupBy { quarantineGroupKey(it.name) }
      .entries
      .sortedWith(
        compareBy<Map.Entry<String, List<File>>> { entry ->
          entry.value.minOf { it.lastModified() }
        }.thenBy { it.key },
      )
      .map { entry -> entry.value to entry.value.sumOf { it.length() } }
  }

  private fun pruneInvalidDirIfNeeded() {
    val groups = sortedQuarantineGroupsLocked().toMutableList()
    var total = groups.sumOf { it.second }
    while (total > MAX_INVALID_QUARANTINE_BYTES && groups.isNotEmpty()) {
      val (oldestGroup, _) = groups.removeAt(0)
      for (member in oldestGroup) {
        val len = member.length()
        if (runCatching { member.delete() }.getOrDefault(false)) {
          total = (total - len).coerceAtLeast(0L)
        }
      }
    }
  }

  /**
   * Reclaims the oldest complete quarantined groups inside `invalid/` when quota pressure comes
   * from historical quarantine files. Deletes nothing unless evicting quarantine groups can free
   * at least [neededBytes], and never touches valid pending batches in `inboxDir`.
   * Caller must hold `lockFor(inboxDir)`.
   */
  private fun reclaimQuarantineForIncomingLocked(neededBytes: Long) {
    if (neededBytes <= 0L) return
    val groups = sortedQuarantineGroupsLocked()
    if (groups.isEmpty()) return
    val toEvict = mutableListOf<List<File>>()
    var plannedBytes = 0L
    for ((members, groupBytes) in groups) {
      toEvict.add(members)
      plannedBytes += groupBytes
      if (plannedBytes >= neededBytes) break
    }
    if (plannedBytes < neededBytes) {
      return
    }
    for (members in toEvict) {
      for (member in members) {
        runCatching { member.delete() }
      }
    }
  }

  private fun totalInboxBytesRecursive(): Long {
    if (!inboxDir.isDirectory) return 0L
    return inboxDir.walkTopDown().filter { it.isFile }.sumOf { it.length() }
  }

  private fun quarantineCorruptManifest(manifestFile: File, batchPrefix: String) {
    val targetDir = invalidDir
    val attPrefix = "$batchPrefix-att-"
    inboxDir.listFiles()?.forEach { child ->
      if (child.isFile && child.name.startsWith(attPrefix)) {
        moveFileIntoDir(child, targetDir)
      } else if (child.isFile && child.name == "$batchPrefix.attempts") {
        runCatching { child.delete() }
      }
    }
    moveFileIntoDir(manifestFile, targetDir)
    pruneInvalidDirIfNeeded()
  }

  /**
   * Sweeps top-level unmanifested crash leftovers (`*-att-*.bin`, `*.tmp`, `*.attempts` without a
   * matching `<batchId>.manifest`). Under normal writes, leaves files younger than
   * [ORPHAN_SWEEP_AGE_MS] untouched; when `aggressive == true` (quota pressure), reclaims all
   * unmanifested leftovers immediately. Concurrent in-process writes are serialized by
   * `lockFor(inboxDir)`, which the caller must hold.
   */
  private fun collectManifestAttachmentNames(manifestFile: File): Set<String> {
    return runCatching {
      DataInputStream(FileInputStream(manifestFile)).use { input ->
        val magic = input.readInt()
        val version = input.readInt()
        if (magic != MANIFEST_MAGIC || version !in MANIFEST_VERSION_LEGACY..MANIFEST_VERSION) {
          return@use emptySet()
        }
        val readStr: () -> String = if (version >= 2) {
          { readLengthPrefixedUtf8(input) }
        } else {
          { input.readUTF() }
        }
        readStr() // batchId
        input.readLong() // createdAtMs
        if (version >= 3) readStr() // scope
        val count = input.readInt()
        if (count <= 0 || count > MAX_BATCH_ITEMS) return@use emptySet()
        val names = HashSet<String>(count)
        repeat(count) {
          readStr() // id
          input.readInt() // kind
          readStr() // title
          readStr() // content
          readStr() // mimeType
          if (input.readBoolean()) {
            names.add(readStr())
          }
        }
        names
      }
    }.getOrDefault(emptySet())
  }

  private fun sweepUnmanifestedOrphansLocked(nowMs: Long, aggressive: Boolean = false) {
    if (!inboxDir.isDirectory) return
    val topFiles = inboxDir.listFiles { f -> f.isFile } ?: return
    val manifestPrefixes = HashSet<String>()
    val referencedAttachments = HashSet<String>()
    for (file in topFiles) {
      if (file.name.endsWith(".manifest")) {
        manifestPrefixes.add(file.name.removeSuffix(".manifest"))
        referencedAttachments.addAll(collectManifestAttachmentNames(file))
      }
    }
    for (file in topFiles) {
      val name = file.name
      if (name.endsWith(".manifest") || referencedAttachments.contains(name)) continue
      val ageMs = nowMs - file.lastModified()
      if (!aggressive && ageMs < ORPHAN_SWEEP_AGE_MS) continue
      val orphanPrefix: String? = when {
        name.endsWith(".manifest.tmp") -> name.removeSuffix(".manifest.tmp")
        name.contains("-att-") && name.endsWith(".bin.tmp") -> name.substringBeforeLast("-att-")
        name.endsWith(".tmp") -> name.removeSuffix(".tmp")
        name.endsWith(".attempts") -> {
          val prefix = name.removeSuffix(".attempts")
          if (!manifestPrefixes.contains(prefix)) prefix else null
        }
        name.contains("-att-") && name.endsWith(".bin") -> {
          val prefix = name.substringBeforeLast("-att-")
          if (!manifestPrefixes.contains(prefix)) prefix else null
        }
        else -> null
      }
      if (orphanPrefix != null) {
        runCatching { file.delete() }
      }
    }
  }

  /** Fast lock-free check for whether any `.manifest` file is waiting in `<filesDir>/share-inbox/`. */
  fun hasPendingManifests(): Boolean {
    if (!inboxDir.isDirectory) return false
    val names = inboxDir.list() ?: return false
    return names.any { it.endsWith(".manifest") }
  }

  /**
   * Validates and atomically persists one incoming share intent to `<filesDir>/share-inbox/`,
   * returning both the persisted batch (or `null`), the count of skipped/rejected items, and
   * the specific [ShareRejectReason] when `batch == null`.
   *
   * Single counting contract: `preOversizeCount`, `preUnavailableCount`, and `preCappedCount`
   * strictly count URIs filtered out before `streamUris` (and therefore absent from `streamUris`).
   */
  fun writeBatchWithStats(
    action: String,
    mimeType: String,
    subject: String,
    text: String?,
    streamUris: List<String>,
    streamBytes: Map<String, ByteArray>,
    streamMimeTypes: Map<String, String> = emptyMap(),
    preOversizeCount: Int = 0,
    preUnavailableCount: Int = 0,
    preCappedCount: Int = 0,
    scope: String? = null,
    batchId: String = UUID.randomUUID().toString(),
    createdAtMs: Long = System.currentTimeMillis(),
  ): WriteBatchResult {
    val safeBatchId = sanitizeId(batchId)
    val parsedResult = ShareIntentBridge.buildParsedItemsWithStats(
      action = action,
      mimeType = mimeType,
      subject = subject,
      text = text,
      streamUris = streamUris,
      streamBytes = streamBytes,
      streamMimeTypes = streamMimeTypes,
      idPrefix = safeBatchId,
    )
    val parsed = parsedResult.items
    val totalSkippedBeforeWrite =
      parsedResult.skippedCount +
        preOversizeCount.coerceAtLeast(0) +
        preUnavailableCount.coerceAtLeast(0) +
        preCappedCount.coerceAtLeast(0)
    if (parsed.isEmpty()) {
      val reason = when {
        parsedResult.oversizeCount + preOversizeCount > 0 -> ShareRejectReason.OVERSIZE_ITEM
        parsedResult.unreadableCount + preUnavailableCount > 0 -> ShareRejectReason.STREAM_UNREADABLE
        parsedResult.cappedCount + preCappedCount > 0 -> ShareRejectReason.BATCH_LIMIT_EXCEEDED
        else -> ShareRejectReason.UNSUPPORTED_PAYLOAD
      }
      return WriteBatchResult(
        batch = null,
        skippedCount = totalSkippedBeforeWrite,
        rejectReason = reason,
      )
    }

    val persistedItems = parsed.mapIndexed { idx, candidate ->
      PersistedShareItem(
        id = candidate.id,
        kind = candidate.kind,
        title = candidate.title,
        content = candidate.content,
        mimeType = candidate.mimeType,
        attachmentFileName = if (candidate.bytes != null) "$safeBatchId-att-$idx.bin" else null,
      )
    }
    val manifestBytes = try {
      val baos = ByteArrayOutputStream()
      DataOutputStream(baos).use { out ->
        out.writeInt(MANIFEST_MAGIC)
        out.writeInt(MANIFEST_VERSION)
        writeLengthPrefixedUtf8(out, safeBatchId)
        out.writeLong(createdAtMs)
        writeLengthPrefixedUtf8(out, scope.orEmpty())
        out.writeInt(persistedItems.size)
        for (item in persistedItems) {
          writeLengthPrefixedUtf8(out, item.id)
          out.writeInt(item.kind)
          writeLengthPrefixedUtf8(out, item.title)
          writeLengthPrefixedUtf8(out, item.content)
          writeLengthPrefixedUtf8(out, item.mimeType)
          out.writeBoolean(item.attachmentFileName != null)
          if (item.attachmentFileName != null) {
            writeLengthPrefixedUtf8(out, item.attachmentFileName)
          }
        }
        out.flush()
      }
      baos.toByteArray()
    } catch (_: Throwable) {
      return WriteBatchResult(
        batch = null,
        skippedCount = totalSkippedBeforeWrite + parsed.size,
        rejectReason = ShareRejectReason.OVERSIZE_ITEM,
      )
    }
    val attachmentBytes = parsed.sumOf { (it.bytes?.size ?: 0).toLong() }

    return synchronized(lockFor(inboxDir)) {
      if (!inboxDir.exists() && !inboxDir.mkdirs()) {
        return@synchronized WriteBatchResult(
          batch = null,
          skippedCount = totalSkippedBeforeWrite + parsed.size,
          rejectReason = ShareRejectReason.STORAGE_UNAVAILABLE,
        )
      }
      pruneInvalidDirIfNeeded()
      sweepUnmanifestedOrphansLocked(createdAtMs)
      val topFiles = inboxDir.listFiles { f -> f.isFile } ?: emptyArray()
      val pendingManifestCount = topFiles.count { it.name.endsWith(".manifest") }
      if (pendingManifestCount >= MAX_PENDING_BATCHES) {
        return@synchronized WriteBatchResult(
          batch = null,
          skippedCount = totalSkippedBeforeWrite + parsed.size,
          rejectReason = ShareRejectReason.QUOTA_EXCEEDED,
        )
      }
      if (safeChildFile("$safeBatchId.manifest")?.exists() == true) {
        return@synchronized WriteBatchResult(
          batch = null,
          skippedCount = totalSkippedBeforeWrite + parsed.size,
          rejectReason = ShareRejectReason.STORAGE_UNAVAILABLE,
        )
      }

      val incomingBytes = attachmentBytes + manifestBytes.size.toLong()
      var existingBytes = totalInboxBytesRecursive()
      if (existingBytes + incomingBytes > MAX_TOTAL_INBOX_BYTES) {
        sweepUnmanifestedOrphansLocked(createdAtMs, aggressive = true)
        existingBytes = totalInboxBytesRecursive()
        if (existingBytes + incomingBytes > MAX_TOTAL_INBOX_BYTES) {
          reclaimQuarantineForIncomingLocked(existingBytes + incomingBytes - MAX_TOTAL_INBOX_BYTES)
          existingBytes = totalInboxBytesRecursive()
          if (existingBytes + incomingBytes > MAX_TOTAL_INBOX_BYTES) {
            return@synchronized WriteBatchResult(
              batch = null,
              skippedCount = totalSkippedBeforeWrite + parsed.size,
              rejectReason = ShareRejectReason.QUOTA_EXCEEDED,
            )
          }
        }
      }

      val writtenAttachments = mutableListOf<File>()
      try {
        parsed.forEachIndexed { idx, candidate ->
          if (candidate.bytes != null) {
            val name = "$safeBatchId-att-$idx.bin"
            val dest = safeChildFile(name) ?: throw IllegalStateException("unsafe attachment path")
            val tmp = safeChildFile("$name.tmp") ?: throw IllegalStateException("unsafe temp path")
            FileOutputStream(tmp).use { out ->
              out.write(candidate.bytes)
              out.fd.sync()
            }
            if (!tmp.renameTo(dest)) {
              tmp.copyTo(dest, overwrite = true)
              tmp.delete()
            }
            writtenAttachments.add(dest)
          }
        }

        val manifestTmp = safeChildFile("$safeBatchId.manifest.tmp")
          ?: throw IllegalStateException("unsafe manifest tmp")
        val manifestDest = safeChildFile("$safeBatchId.manifest")
          ?: throw IllegalStateException("unsafe manifest dest")
        FileOutputStream(manifestTmp).use { fos ->
          fos.write(manifestBytes)
          fos.flush()
          fos.fd.sync()
        }
        if (!manifestTmp.renameTo(manifestDest)) {
          manifestTmp.copyTo(manifestDest, overwrite = true)
          manifestTmp.delete()
        }
        WriteBatchResult(
          batch = PersistedShareBatch(
            batchId = safeBatchId,
            createdAtMs = createdAtMs,
            items = persistedItems,
            scope = scope,
          ),
          skippedCount = totalSkippedBeforeWrite,
          rejectReason = ShareRejectReason.NONE,
        )
      } catch (_: Throwable) {
        writtenAttachments.forEach { runCatching { it.delete() } }
        safeChildFile("$safeBatchId.manifest.tmp")?.delete()
        safeChildFile("$safeBatchId.manifest")?.delete()
        WriteBatchResult(
          batch = null,
          skippedCount = totalSkippedBeforeWrite + parsed.size,
          rejectReason = ShareRejectReason.STORAGE_UNAVAILABLE,
        )
      }
    }
  }

  /**
   * Validates and atomically persists one incoming share intent to `<filesDir>/share-inbox/`.
   * Returns `null` without leaving orphan files if zero valid items could be accepted.
   */
  fun writeBatch(
    action: String,
    mimeType: String,
    subject: String,
    text: String?,
    streamUris: List<String>,
    streamBytes: Map<String, ByteArray>,
    streamMimeTypes: Map<String, String> = emptyMap(),
    batchId: String = UUID.randomUUID().toString(),
    createdAtMs: Long = System.currentTimeMillis(),
  ): PersistedShareBatch? = writeBatchWithStats(
    action = action,
    mimeType = mimeType,
    subject = subject,
    text = text,
    streamUris = streamUris,
    streamBytes = streamBytes,
    streamMimeTypes = streamMimeTypes,
    batchId = batchId,
    createdAtMs = createdAtMs,
  ).batch

  /** Lists pending persisted batches in deterministic `(createdAtMs, batchId)` FIFO order. */
  fun listPendingBatches(
    nowMs: Long = System.currentTimeMillis(),
  ): List<PersistedShareBatch> = synchronized(lockFor(inboxDir)) {
    sweepUnmanifestedOrphansLocked(nowMs)
    val files = inboxDir.listFiles { f -> f.isFile && f.name.endsWith(".manifest") } ?: return@synchronized emptyList()
    val batches = mutableListOf<PersistedShareBatch>()
    for (file in files) {
      val decoded = runCatching {
        DataInputStream(FileInputStream(file)).use { input ->
          val magic = input.readInt()
          val version = input.readInt()
          if (magic != MANIFEST_MAGIC || version !in MANIFEST_VERSION_LEGACY..MANIFEST_VERSION) {
            return@use null
          }
          val readStr: () -> String = if (version >= 2) {
            { readLengthPrefixedUtf8(input) }
          } else {
            { input.readUTF() }
          }
          val batchId = readStr()
          val createdAtMs = input.readLong()
          val scope = if (version >= 3) readStr().ifEmpty { null } else null
          val count = input.readInt()
          if (count <= 0 || count > MAX_BATCH_ITEMS) {
            return@use null
          }
          val items = ArrayList<PersistedShareItem>(count)
          repeat(count) {
            val id = readStr()
            val kind = input.readInt()
            val title = readStr()
            val content = readStr()
            val mimeType = readStr()
            val hasAtt = input.readBoolean()
            val attName = if (hasAtt) readStr() else null
            items.add(
              PersistedShareItem(
                id = id,
                kind = kind,
                title = title,
                content = content,
                mimeType = mimeType,
                attachmentFileName = attName,
              ),
            )
          }
          PersistedShareBatch(batchId = batchId, createdAtMs = createdAtMs, items = items, scope = scope)
        }
      }.getOrNull()
      if (decoded == null) {
        val batchPrefix = file.name.removeSuffix(".manifest")
        quarantineCorruptManifest(file, batchPrefix)
      } else {
        batches.add(decoded)
      }
    }
    batches.sortWith(compareBy<PersistedShareBatch> { it.createdAtMs }.thenBy { it.batchId })
    batches
  }

  fun readAttachmentBytes(item: PersistedShareItem): ByteArray? = synchronized(lockFor(inboxDir)) {
    val name = item.attachmentFileName ?: return@synchronized null
    val file = safeChildFile(name) ?: return@synchronized null
    if (!file.isFile) return@synchronized null
    val len = file.length()
    if (len <= 0L || len > ShareIntentBridge.MAX_ATTACHMENT_BYTES.toLong()) return@synchronized null
    runCatching { file.readBytes() }.getOrNull()
  }

  fun incrementAttempts(batchId: String): Int = synchronized(lockFor(inboxDir)) {
    val file = safeChildFile("$batchId.attempts") ?: return@synchronized MAX_INGEST_ATTEMPTS
    val prev = runCatching {
      if (file.isFile) file.readText().trim().toIntOrNull() ?: 0 else 0
    }.getOrDefault(0)
    val next = prev + 1
    runCatching { file.writeText(next.toString()) }
    next
  }

  fun clearAttempts(batchId: String): Unit = synchronized(lockFor(inboxDir)) {
    safeChildFile("$batchId.attempts")?.delete()
  }

  fun quarantineBatch(batch: PersistedShareBatch): Unit = synchronized(lockFor(inboxDir)) {
    val targetDir = invalidDir
    for (item in batch.items) {
      val name = item.attachmentFileName ?: continue
      safeChildFile(name)?.let { moveFileIntoDir(it, targetDir) }
    }
    safeChildFile("${batch.batchId}.manifest")?.let { moveFileIntoDir(it, targetDir) }
    clearAttempts(batch.batchId)
    pruneInvalidDirIfNeeded()
  }

  fun removeCommittedBatch(batch: PersistedShareBatch): Unit = synchronized(lockFor(inboxDir)) {
    for (item in batch.items) {
      val name = item.attachmentFileName ?: continue
      safeChildFile(name)?.delete()
    }
    safeChildFile("${batch.batchId}.manifest")?.delete()
    clearAttempts(batch.batchId)
  }
}

/**
 * Zero-JNA / zero-UniFFI Android `ACTION_SEND` / `ACTION_SEND_MULTIPLE` narrow bridge.
 * Extracts shared URLs, plain text, images, or PDFs (`<= 64 MiB` bounded `content://` streams),
 * drains durable `<filesDir>/share-inbox/` batches in strict FIFO order with single-flight
 * re-drain coalescing, quarantines permanently corrupt or repeatedly failing batches into
 * `invalid/`, and deletes persisted manifests ONLY after SQLite confirms durable receipt
 * (`nativeShareIsDurablyCommitted`).
 */
class ShareIntentBridge(
  private val handleProvider: () -> Long,
) {
  companion object {
    const val KIND_URL: Int = 0
    const val KIND_TEXT: Int = 1
    const val KIND_IMAGE: Int = 2
    const val KIND_PDF: Int = 3
    const val MAX_ATTACHMENT_BYTES: Int = 64 * 1024 * 1024
    const val MAX_BATCH_ITEMS: Int = ShareDiskInbox.MAX_BATCH_ITEMS
    const val EXTRA_FROM_SHARE_RECEIVER: String = "app.affine.pro.host.EXTRA_FROM_SHARE_RECEIVER"
    private const val HISTORY_LAUNCH_FLAG: Int = 0x00100000 // Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY

    fun isHistoryLaunch(flags: Int): Boolean = (flags and HISTORY_LAUNCH_FLAG) != 0

    fun isShareActionIntent(candidate: Intent?): Boolean {
      val action = candidate?.action ?: return false
      return action == Intent.ACTION_SEND || action == Intent.ACTION_SEND_MULTIPLE
    }

    /**
     * Classifies a shared stream attachment into `KIND_IMAGE` or `KIND_PDF`, failing closed (`null`)
     * on unsupported binary MIME types.
     */
    fun classifyAttachmentKind(mimeType: String?, uriString: String): Int? {
      val cleanMime = mimeType?.trim()?.lowercase() ?: ""
      val cleanUri = uriString.trim().lowercase()
      if (
        cleanMime == "application/pdf" ||
        ((cleanMime.isEmpty() || cleanMime == "*/*" || cleanMime == "application/octet-stream") &&
          cleanUri.endsWith(".pdf"))
      ) {
        return KIND_PDF
      }
      if (
        cleanMime.startsWith("image/") ||
        ((cleanMime.isEmpty() || cleanMime == "*/*") &&
          (cleanUri.endsWith(".png") ||
            cleanUri.endsWith(".jpg") ||
            cleanUri.endsWith(".jpeg") ||
            cleanUri.endsWith(".webp") ||
            cleanUri.endsWith(".gif")))
      ) {
        return KIND_IMAGE
      }
      return null
    }

    data class ParsedShareCandidate(
      val id: String,
      val kind: Int,
      val title: String,
      val content: String,
      val mimeType: String,
      val bytes: ByteArray?,
    )

    data class ParseShareResult(
      val items: List<ParsedShareCandidate>,
      val skippedCount: Int,
      val oversizeCount: Int = 0,
      val unreadableCount: Int = 0,
      val cappedCount: Int = 0,
    )

    data class ResolvedStreamsResult(
      val bytesByUri: Map<String, ByteArray>,
      val oversizeCount: Int,
      val unavailableCount: Int = 0,
      val cappedCount: Int = 0,
    )

    /**
     * Pure-Kotlin validator building canonical share candidates and skipped item count for
     * both `ShareDiskInbox` and direct `enqueueParsedPayloads`.
     */
    fun buildParsedItemsWithStats(
      action: String,
      mimeType: String,
      subject: String,
      text: String?,
      streamUris: List<String>,
      streamBytes: Map<String, ByteArray>,
      streamMimeTypes: Map<String, String> = emptyMap(),
      idPrefix: String,
    ): ParseShareResult {
      val out = mutableListOf<ParsedShareCandidate>()
      var skipped = 0
      var oversize = 0
      var unreadable = 0
      var capped = 0
      var remainingBudget = MAX_ATTACHMENT_BYTES
      if (action == "android.intent.action.SEND") {
        if (!text.isNullOrBlank()) {
          val trimmed = text.trim()
          val kind = if (trimmed.startsWith("https://") || trimmed.startsWith("http://")) {
            KIND_URL
          } else {
            KIND_TEXT
          }
          out.add(
            ParsedShareCandidate(
              id = "$idPrefix-0",
              kind = kind,
              title = subject,
              content = trimmed,
              mimeType = "text/plain",
              bytes = null,
            ),
          )
        }
        streamUris.forEachIndexed { idx, uriString ->
          if (out.size >= MAX_BATCH_ITEMS) {
            capped += 1
            skipped += 1
            return@forEachIndexed
          }
          val trimmedUri = uriString.trim()
          if (
            !(trimmedUri.startsWith("content://") ||
              trimmedUri.startsWith("https://") ||
              trimmedUri.startsWith("http://"))
          ) {
            skipped += 1
            return@forEachIndexed
          }
          val bytes = streamBytes[uriString]
          if (bytes == null || bytes.isEmpty() || bytes.size > remainingBudget) {
            if (bytes != null && bytes.size > remainingBudget) {
              oversize += 1
            } else {
              unreadable += 1
            }
            skipped += 1
            return@forEachIndexed
          }
          val effectiveMime = streamMimeTypes[uriString]?.takeIf { it.isNotBlank() } ?: mimeType
          val attKind = classifyAttachmentKind(effectiveMime, trimmedUri)
          if (attKind == null) {
            skipped += 1
            return@forEachIndexed
          }
          val itemSuffix = if (attKind == KIND_PDF) "pdf" else "img"
          remainingBudget -= bytes.size
          out.add(
            ParsedShareCandidate(
              id = "$idPrefix-$itemSuffix-$idx",
              kind = attKind,
              title = subject,
              content = trimmedUri,
              mimeType = if (attKind == KIND_PDF && !effectiveMime.lowercase().contains("pdf")) {
                "application/pdf"
              } else {
                effectiveMime
              },
              bytes = bytes,
            ),
          )
        }
      } else if (action == "android.intent.action.SEND_MULTIPLE") {
        streamUris.forEachIndexed { idx, uriString ->
          if (out.size >= MAX_BATCH_ITEMS) {
            capped += 1
            skipped += 1
            return@forEachIndexed
          }
          val trimmedUri = uriString.trim()
          if (
            !(trimmedUri.startsWith("content://") ||
              trimmedUri.startsWith("https://") ||
              trimmedUri.startsWith("http://"))
          ) {
            skipped += 1
            return@forEachIndexed
          }
          val bytes = streamBytes[uriString]
          if (bytes == null || bytes.isEmpty() || bytes.size > remainingBudget) {
            if (bytes != null && bytes.size > remainingBudget) {
              oversize += 1
            } else {
              unreadable += 1
            }
            skipped += 1
            return@forEachIndexed
          }
          val effectiveMime = streamMimeTypes[uriString]?.takeIf { it.isNotBlank() } ?: mimeType
          val attKind = classifyAttachmentKind(effectiveMime, trimmedUri)
          if (attKind == null) {
            skipped += 1
            return@forEachIndexed
          }
          remainingBudget -= bytes.size
          out.add(
            ParsedShareCandidate(
              id = "$idPrefix-multi-$idx",
              kind = attKind,
              title = subject,
              content = trimmedUri,
              mimeType = if (attKind == KIND_PDF && !effectiveMime.lowercase().contains("pdf")) {
                "application/pdf"
              } else {
                effectiveMime
              },
              bytes = bytes,
            ),
          )
        }
      }
      return ParseShareResult(
        items = out,
        skippedCount = skipped,
        oversizeCount = oversize,
        unreadableCount = unreadable,
        cappedCount = capped,
      )
    }

    fun buildParsedItems(
      action: String,
      mimeType: String,
      subject: String,
      text: String?,
      streamUris: List<String>,
      streamBytes: Map<String, ByteArray>,
      streamMimeTypes: Map<String, String> = emptyMap(),
      idPrefix: String,
    ): List<ParsedShareCandidate> = buildParsedItemsWithStats(
      action = action,
      mimeType = mimeType,
      subject = subject,
      text = text,
      streamUris = streamUris,
      streamBytes = streamBytes,
      streamMimeTypes = streamMimeTypes,
      idPrefix = idPrefix,
    ).items

    private sealed interface BoundedUriRead {
      data class Ok(val bytes: ByteArray) : BoundedUriRead
      data object Oversize : BoundedUriRead
      data object Unavailable : BoundedUriRead
    }

    private fun readContentUriBoundedDetailed(
      resolver: ContentResolver,
      uri: Uri,
      remainingBudgetBytes: Int = MAX_ATTACHMENT_BYTES,
    ): BoundedUriRead {
      val scheme = uri.scheme?.lowercase() ?: return BoundedUriRead.Unavailable
      if (scheme != "content") return BoundedUriRead.Unavailable
      val cap = remainingBudgetBytes.coerceIn(0, MAX_ATTACHMENT_BYTES)
      if (cap <= 0) return BoundedUriRead.Oversize
      return runCatching {
        resolver.openInputStream(uri)?.use { input ->
          val out = ByteArrayOutputStream()
          val buf = ByteArray(64 * 1024)
          var total = 0
          while (true) {
            val n = input.read(buf)
            if (n < 0) break
            if (n == 0) continue
            if (total + n > cap) {
              return BoundedUriRead.Oversize
            }
            out.write(buf, 0, n)
            total += n
          }
          if (total <= 0) BoundedUriRead.Unavailable else BoundedUriRead.Ok(out.toByteArray())
        } ?: BoundedUriRead.Unavailable
      }.getOrElse { BoundedUriRead.Unavailable }
    }

    /**
     * Reads up to `MAX_ATTACHMENT_BYTES` from a `content://` URI via `ContentResolver`.
     * Rejects `file://` or other schemes, unreadable/empty streams, and payloads exceeding 64 MiB.
     */
    fun readContentUriBounded(
      resolver: ContentResolver,
      uri: Uri,
      remainingBudgetBytes: Int = MAX_ATTACHMENT_BYTES,
    ): ByteArray? = (readContentUriBoundedDetailed(resolver, uri, remainingBudgetBytes) as? BoundedUriRead.Ok)?.bytes

    fun extractStreamUrisStatic(intent: Intent?): List<Uri> {
      if (intent == null) return emptyList()
      val out = mutableListOf<Uri>()
      if (intent.action == Intent.ACTION_SEND) {
        @Suppress("DEPRECATION")
        val single = intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)
        if (single != null) out.add(single)
      } else if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
        @Suppress("DEPRECATION")
        val multi = intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM) ?: emptyList()
        out.addAll(multi)
      }
      return out
    }

    fun resolveStreamsWithStatsStatic(
      resolver: ContentResolver,
      uris: List<Uri>,
    ): ResolvedStreamsResult {
      if (uris.isEmpty()) return ResolvedStreamsResult(emptyMap(), 0, 0, 0)
      val resolved = LinkedHashMap<String, ByteArray>()
      var oversizeCount = 0
      var unavailableCount = 0
      var cappedCount = 0
      var remaining = MAX_ATTACHMENT_BYTES
      for (uri in uris) {
        val key = uri.toString()
        if (resolved.containsKey(key)) continue
        if (resolved.size >= MAX_BATCH_ITEMS) {
          cappedCount += 1
          continue
        }
        if (remaining <= 0) {
          oversizeCount += 1
          continue
        }
        when (val read = readContentUriBoundedDetailed(resolver, uri, remaining)) {
          is BoundedUriRead.Ok -> {
            resolved[key] = read.bytes
            remaining -= read.bytes.size
          }
          BoundedUriRead.Oversize -> oversizeCount += 1
          BoundedUriRead.Unavailable -> unavailableCount += 1
        }
      }
      return ResolvedStreamsResult(
        bytesByUri = resolved,
        oversizeCount = oversizeCount,
        unavailableCount = unavailableCount,
        cappedCount = cappedCount,
      )
    }

    fun resolveStreamBytesStatic(resolver: ContentResolver, uris: List<Uri>): Map<String, ByteArray> =
      resolveStreamsWithStatsStatic(resolver, uris).bytesByUri

    /**
     * Maps `(bootstrapCompleted, outcome)` onto the canonical [ShareDrainTarget] contract:
     * - Pre-bootstrap, failed probe (`!outcome.imported`), or any failed local workspace mount
     *   (`outcome.failedWorkspaceIds.isNotEmpty()`) -> [ShareDrainTarget.PendingBootstrap]
     *   (retains manifests & attachments on disk until workspace recovery succeeds);
     * - Healthy bootstrap with a mounted local workspace -> [ShareDrainTarget.DurableWorkspace];
     * - Healthy bootstrap with zero local workspaces -> [ShareDrainTarget.EphemeralStandalone].
     */
    fun resolveDrainTarget(
      bootstrapCompleted: Boolean,
      outcome: BootstrapOutcome?,
    ): ShareDrainTarget {
      if (!bootstrapCompleted || outcome == null || !outcome.isComplete) {
        return ShareDrainTarget.PendingBootstrap
      }
      val wsKey = outcome.connectedWorkspaceKeys.singleOrNull()?.trim().orEmpty()
      return when {
        wsKey.isNotEmpty() -> ShareDrainTarget.DurableWorkspace(wsKey)
        outcome.connectedWorkspaceKeys.isEmpty() && outcome.canCreateDefaultWorkspace -> ShareDrainTarget.EphemeralStandalone
        else -> ShareDrainTarget.PendingBootstrap
      }
    }
  }

  /**
   * Explicit 3-state target contract for `<filesDir>/share-inbox/` draining so pre-bootstrap
   * retention, ephemeral standalone delivery, and SQLite receipt-gated workspace persistence
   * never conflate an empty string.
   */
  sealed interface ShareDrainTarget {
    /** Bootstrap has not yet settled; keep disk batches intact without delivering into demo doc. */
    data object PendingBootstrap : ShareDrainTarget

    /** Bootstrap settled with no mounted SQLite workspace (standalone in-memory mode);
     *  delete each disk batch once all items are consumed into the live session so cold starts
     *  never replay already-delivered shares. */
    data object EphemeralStandalone : ShareDrainTarget

    /** Bootstrap settled with a mounted SQLite workspace (`storageKey`);
     *  delete each disk batch ONLY after `nativeShareIsDurablyCommitted` confirms SQLite receipt. */
    data class DurableWorkspace(val storageKey: String, val scope: String? = null) : ShareDrainTarget
  }

  /** Immutable snapshot of one incoming system share intent staged in the FIFO queue. */
  data class PendingShareDescriptor(
    val action: String,
    val mimeType: String,
    val subject: String,
    val text: String?,
    val streamUris: List<String>,
    val rawUris: List<Uri>,
    val idPrefix: String? = null,
    val streamMimeTypes: Map<String, String> = emptyMap(),
  )

  private var autoBatchSeq: Long = 0L
  private val pendingQueue: ArrayDeque<PendingShareDescriptor> = ArrayDeque()
  private var resolveInFlight: Boolean = false

  private val drainLock = Any()
  private var diskDrainInFlight: Boolean = false
  private var diskDrainPending: Boolean = false

  private fun nextDefaultPrefix(): String {
    autoBatchSeq += 1L
    return "share-${System.nanoTime()}-$autoBatchSeq"
  }

  fun stageDescriptor(descriptor: PendingShareDescriptor) {
    pendingQueue.addLast(descriptor)
  }

  fun stagedIntentCount(): Int = pendingQueue.size

  fun isResolveInFlight(): Boolean = resolveInFlight

  fun isItemConsumed(id: String): Boolean {
    val handle = handleProvider()
    if (handle == 0L) return false
    return NativeBridge.nativeShareIsConsumed(handle, id)
  }

  /**
   * Single authoritative disk-inbox drainer shared by [MainActivity] (via [triggerDiskInboxDrainAsync])
   * and JVM parity tests (directly via [drainDiskInbox]).
   */
  private fun drainDiskInboxPass(
    inbox: ShareDiskInbox,
    drainTargetProvider: (ShareDiskInbox.PersistedShareBatch) -> ShareDrainTarget,
    isReady: () -> Boolean,
    ingestNative: (ShareDrainTarget) -> Int,
    onBatchQuarantined: (String) -> Unit,
    runNative: (() -> Unit) -> Unit,
  ): Int {
    var totalCommitted = 0
    val batches = inbox.listPendingBatches()
    for (batch in batches) {
      val bytesByItemId = LinkedHashMap<String, ByteArray>()
      var missingAttachment = false
      for (item in batch.items) {
        if (item.attachmentFileName != null) {
          val bytes = inbox.readAttachmentBytes(item)
          if (bytes == null) {
            missingAttachment = true
            break
          }
          bytesByItemId[item.id] = bytes
        }
      }
      var unresolved = false
      var shouldRemoveBatch = false
      var mountedWorkspaceAttempted = false
      var batchCommittedCount = 0
      var readyForBatch = false
      var nativeBlockCompleted = false

      runNative {
        val handle = handleProvider()
        if (handle == 0L || !isReady() || NativeBridge.nativeIsPageReadonly(handle)) {
          return@runNative
        }
        val target = drainTargetProvider(batch)
        if (target is ShareDrainTarget.PendingBootstrap) {
          unresolved = true
          return@runNative
        }
        if (missingAttachment) {
          readyForBatch = true
          return@runNative
        }
        val durableWsKey = (target as? ShareDrainTarget.DurableWorkspace)?.storageKey?.trim().orEmpty()
        if (target is ShareDrainTarget.DurableWorkspace && durableWsKey.isEmpty()) {
          return@runNative
        }
        readyForBatch = true
        val isDurableWorkspace = target is ShareDrainTarget.DurableWorkspace
        mountedWorkspaceAttempted = isDurableWorkspace
        var needsIngest = false

        for (item in batch.items) {
          if (isDurableWorkspace && NativeBridge.nativeShareIsDurablyCommitted(handle, durableWsKey, item.id)) {
            continue
          }
          if (!isDurableWorkspace && NativeBridge.nativeShareIsConsumed(handle, item.id)) {
            continue
          }
          val ok = if (item.attachmentFileName != null) {
            val bytes = bytesByItemId[item.id] ?: continue
            NativeBridge.nativeShareEnqueueBytes(
              handle,
              item.id,
              item.kind,
              item.title,
              item.content,
              item.mimeType,
              bytes,
            )
          } else {
            NativeBridge.nativeShareEnqueue(
              handle,
              item.id,
              item.kind,
              item.title,
              item.content,
              item.mimeType,
            )
          }
          if (ok || NativeBridge.nativeSharePendingCount(handle) > 0) {
            needsIngest = true
          }
        }

        if (needsIngest || NativeBridge.nativeSharePendingCount(handle) > 0) {
          batchCommittedCount = ingestNative(target)
        }

        shouldRemoveBatch = if (isDurableWorkspace) {
          batch.items.all { item ->
            NativeBridge.nativeShareIsDurablyCommitted(handle, durableWsKey, item.id)
          }
        } else {
          batch.items.all { item ->
            NativeBridge.nativeShareIsConsumed(handle, item.id)
          }
        }
        nativeBlockCompleted = true
      }

      if (unresolved) continue
      if (missingAttachment && readyForBatch) {
        inbox.quarantineBatch(batch)
        onBatchQuarantined(batch.batchId)
        continue
      }
      totalCommitted += batchCommittedCount
      if (!readyForBatch || !nativeBlockCompleted) {
        break
      }
      if (shouldRemoveBatch) {
        inbox.removeCommittedBatch(batch)
      } else if (mountedWorkspaceAttempted && batch.scope == null) {
        val attempts = inbox.incrementAttempts(batch.batchId)
        if (attempts >= ShareDiskInbox.MAX_INGEST_ATTEMPTS) {
          inbox.quarantineBatch(batch)
          onBatchQuarantined(batch.batchId)
        }
      }
    }
    return totalCommitted
  }

  /**
   * Synchronously drains `<filesDir>/share-inbox/` using single-flight coalescing under [ShareDrainTarget].
   */
  fun drainDiskInbox(
    inbox: ShareDiskInbox,
    drainTargetProvider: (ShareDiskInbox.PersistedShareBatch) -> ShareDrainTarget = { ShareDrainTarget.EphemeralStandalone },
    isReady: () -> Boolean,
    ingestNative: (ShareDrainTarget) -> Int,
    onBatchQuarantined: (String) -> Unit = {},
    runNative: (() -> Unit) -> Unit = { it() },
  ): Int {
    if (!inbox.hasPendingManifests() || !isReady() || handleProvider() == 0L) {
      return 0
    }
    synchronized(drainLock) {
      if (diskDrainInFlight) {
        diskDrainPending = true
        return 0
      }
      diskDrainInFlight = true
      diskDrainPending = false
    }
    var total = 0
    try {
      while (true) {
        total += drainDiskInboxPass(
          inbox = inbox,
          drainTargetProvider = drainTargetProvider,
          isReady = isReady,
          ingestNative = ingestNative,
          onBatchQuarantined = onBatchQuarantined,
          runNative = runNative,
        )
        val shouldRepeat = synchronized(drainLock) {
          if (diskDrainPending && inbox.hasPendingManifests()) {
            diskDrainPending = false
            true
          } else {
            diskDrainPending = false
            diskDrainInFlight = false
            false
          }
        }
        if (!shouldRepeat) break
      }
      return total
    } catch (t: Throwable) {
      synchronized(drainLock) {
        diskDrainPending = false
        diskDrainInFlight = false
      }
      throw t
    }
  }

  /**
   * Asynchronous single-flight disk-inbox trigger used by [MainActivity].
   * Performs a fast non-blocking manifest check before spawning any worker thread and coalesces
   * concurrent `onNewIntent` / `onResume` triggers via `diskDrainPending`.
   */
  fun triggerDiskInboxDrainAsync(
    inbox: ShareDiskInbox,
    drainTargetProvider: (ShareDiskInbox.PersistedShareBatch) -> ShareDrainTarget,
    isReady: () -> Boolean,
    ingestNative: (ShareDrainTarget) -> Int,
    runNative: (() -> Unit) -> Unit,
    onBatchQuarantined: (String) -> Unit = {},
  ) {
    if (!inbox.hasPendingManifests() || !isReady() || handleProvider() == 0L) {
      return
    }
    synchronized(drainLock) {
      if (diskDrainInFlight) {
        diskDrainPending = true
        return
      }
      diskDrainInFlight = true
      diskDrainPending = false
    }
    Thread {
      try {
        while (true) {
          drainDiskInboxPass(
            inbox = inbox,
            drainTargetProvider = drainTargetProvider,
            isReady = isReady,
            ingestNative = ingestNative,
            onBatchQuarantined = onBatchQuarantined,
            runNative = runNative,
          )
          val shouldRepeat = synchronized(drainLock) {
            if (diskDrainPending && inbox.hasPendingManifests()) {
              diskDrainPending = false
              true
            } else {
              diskDrainPending = false
              diskDrainInFlight = false
              false
            }
          }
          if (!shouldRepeat) break
        }
      } catch (_: Throwable) {
        synchronized(drainLock) {
          diskDrainPending = false
          diskDrainInFlight = false
        }
      }
    }.start()
  }

  fun drainStagedQueue(
    isReady: () -> Boolean,
    resolveStreamAsync: (PendingShareDescriptor, (Map<String, ByteArray>) -> Unit) -> Unit,
    ingestNative: () -> Int,
  ) {
    if (!isReady() || resolveInFlight || handleProvider() == 0L) {
      return
    }
    while (true) {
      val next = pendingQueue.removeFirstOrNull()
      if (next == null) {
        if (pendingCount() > 0) {
          ingestNative()
        }
        return
      }
      if (next.streamUris.isEmpty()) {
        enqueueParsedPayloads(
          action = next.action,
          mimeType = next.mimeType,
          subject = next.subject,
          text = next.text,
          streamUris = emptyList(),
          streamBytes = emptyMap(),
          streamMimeTypes = next.streamMimeTypes,
          idPrefix = next.idPrefix,
        )
        ingestNative()
        continue
      }
      resolveInFlight = true
      resolveStreamAsync(next) { resolvedBytes ->
        resolveInFlight = false
        if (handleProvider() != 0L) {
          enqueueParsedPayloads(
            action = next.action,
            mimeType = next.mimeType,
            subject = next.subject,
            text = next.text,
            streamUris = next.streamUris,
            streamBytes = resolvedBytes,
            streamMimeTypes = next.streamMimeTypes,
            idPrefix = next.idPrefix,
          )
          if (isReady()) {
            ingestNative()
          }
          drainStagedQueue(
            isReady = isReady,
            resolveStreamAsync = resolveStreamAsync,
            ingestNative = ingestNative,
          )
        }
      }
      return
    }
  }

  fun extractStreamUris(intent: Intent?): List<Uri> = extractStreamUrisStatic(intent)

  fun resolveStreamBytes(resolver: ContentResolver, uris: List<Uri>): Map<String, ByteArray> =
    resolveStreamBytesStatic(resolver, uris)

  fun enqueueParsedPayloads(
    action: String,
    mimeType: String,
    subject: String,
    text: String?,
    streamUris: List<String>,
    streamBytes: Map<String, ByteArray> = emptyMap(),
    streamMimeTypes: Map<String, String> = emptyMap(),
    idPrefix: String? = null,
  ): Int {
    val handle = handleProvider()
    if (handle == 0L) return 0
    val effectivePrefix = idPrefix ?: nextDefaultPrefix()
    val candidates = buildParsedItems(
      action = action,
      mimeType = mimeType,
      subject = subject,
      text = text,
      streamUris = streamUris,
      streamBytes = streamBytes,
      streamMimeTypes = streamMimeTypes,
      idPrefix = effectivePrefix,
    )
    var accepted = 0
    for (item in candidates) {
      val ok = if (item.bytes != null) {
        NativeBridge.nativeShareEnqueueBytes(
          handle,
          item.id,
          item.kind,
          item.title,
          item.content,
          item.mimeType,
          item.bytes,
        )
      } else {
        NativeBridge.nativeShareEnqueue(
          handle,
          item.id,
          item.kind,
          item.title,
          item.content,
          item.mimeType,
        )
      }
      if (ok) {
        accepted += 1
      }
    }
    return accepted
  }

  fun pendingCount(): Int {
    val handle = handleProvider()
    if (handle == 0L) return 0
    return NativeBridge.nativeSharePendingCount(handle)
  }

  fun drainJson(): String {
    val handle = handleProvider()
    if (handle == 0L) return "[]"
    return NativeBridge.nativeShareDrainJson(handle) ?: "[]"
  }
}

internal object ExportFiles {
  const val DIRECTORY = "affine-exports"
  const val TTL_MS = 24L * 60L * 60L * 1000L
  private val folderId = Regex("[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")

  fun mime(name: String): String? {
    if (name.toByteArray(Charsets.UTF_8).size > 124 || name.startsWith('.') ||
      name.contains("..") || name.any { it == '/' || it == '\\' || it == ':' || it.isISOControl() }
    ) return null
    return when (name.substringAfterLast('.', "")) {
      "md" -> "text/markdown"
      "png" -> "image/png"
      "pdf" -> "application/pdf"
      else -> null
    }
  }

  fun root(context: Context): File = File(context.cacheDir.canonicalFile, DIRECTORY)

  fun authority(context: Context) = "${context.packageName}.exports"

  fun uri(context: Context, file: File): Uri = Uri.Builder()
    .scheme("content").authority(authority(context))
    .appendPath(file.parentFile?.name.orEmpty()).appendPath(file.name).build()

  fun resolve(root: File, id: String, name: String): File? {
    if (!folderId.matches(id) || mime(name) == null) return null
    val expectedRoot = root.absoluteFile
    if (expectedRoot.canonicalFile != expectedRoot) return null
    val directory = File(expectedRoot, id)
    val file = File(directory, name)
    return file.takeIf { it.canonicalFile == it && it.isFile }
  }

  fun clean(root: File, now: Long) {
    if (root.canonicalFile != root.absoluteFile) return
    for (entry in root.listFiles().orEmpty()) {
      if (!folderId.matches(entry.name) || entry.canonicalFile != entry.absoluteFile) continue
      if (entry.lastModified() < now - TTL_MS) {
        for (file in entry.listFiles().orEmpty()) {
          if (mime(file.name) != null && file.canonicalFile == file.absoluteFile && file.isFile) {
            file.delete()
          }
        }
        entry.delete()
      }
    }
  }
}

/** Serves a single private export to an app with a temporary URI grant. */
class ExportFileProvider : ContentProvider() {
  override fun onCreate() = true

  private fun resolve(uri: Uri): File? {
    val owner = context ?: return null
    if (uri.scheme != "content" || uri.authority != ExportFiles.authority(owner) ||
      uri.query != null || uri.fragment != null || uri.pathSegments.size != 2
    ) return null
    return try {
      ExportFiles.resolve(ExportFiles.root(owner), uri.pathSegments[0], uri.pathSegments[1])
    } catch (_: java.io.IOException) {
      null
    }
  }

  override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
    if (mode != "r") throw FileNotFoundException()
    val file = resolve(uri) ?: throw FileNotFoundException()
    return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
  }

  override fun getType(uri: Uri): String? = resolve(uri)?.let { ExportFiles.mime(it.name) }

  override fun query(
    uri: Uri,
    projection: Array<out String>?,
    selection: String?,
    selectionArgs: Array<out String>?,
    sortOrder: String?,
  ): Cursor? {
    val file = resolve(uri) ?: return null
    val names = (projection?.toList() ?: listOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE))
      .filter { it == OpenableColumns.DISPLAY_NAME || it == OpenableColumns.SIZE }
    return MatrixCursor(names.toTypedArray()).apply {
      addRow(names.map { if (it == OpenableColumns.DISPLAY_NAME) file.name else file.length() })
    }
  }

  override fun insert(uri: Uri, values: ContentValues?): Uri? = null
  override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?) = 0
  override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
}

/** An original goes directly to the document the user picks. It never enters the export provider. */
internal class OriginalDownload(private val wire: ByteArray) {
  private val input = ByteBuffer.wrap(wire)
  val generation = input.long

  private fun readString(): String {
    val size = input.get().toInt() and 0xff
    require(size in 1 until input.remaining())
    return ByteArray(size).also { input.get(it) }.decodeToString(throwOnInvalidSequence = true)
  }

  init { require(input.get().toInt() == 0) }
  val mime = readString()
  val name = readString()

  init {
    require(mime.contains('/') && mime.none { it.isISOControl() })
    require(!name.startsWith('.') && !name.contains("..") &&
      name.none { it == '/' || it == '\\' || it == ':' || it.isISOControl() })
  }

  fun intent() = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
    addCategory(Intent.CATEGORY_OPENABLE)
    type = mime
    putExtra(Intent.EXTRA_TITLE, name)
  }

  fun writeTo(output: java.io.OutputStream?) {
    requireNotNull(output).use { it.write(wire, input.position(), input.remaining()) }
  }
}

internal enum class ExportOutcome(val code: Int) {
  FAILED(0), COMPLETED(1), DISMISSED(2)
}

internal class NativeDocumentExport(
  private val activity: Activity,
  private val isCurrent: (Long) -> Boolean,
  private val openOutput: (Uri) -> java.io.OutputStream? = { activity.contentResolver.openOutputStream(it, "w") },
  private val finish: (Long, ExportOutcome) -> Unit,
) {
  fun clean() {
    worker.execute { runCatching { ExportFiles.clean(ExportFiles.root(activity), System.currentTimeMillis()) } }
  }

  private var pending: OriginalDownload? = null
  private var requestCode = 0x4000
  // Keep only the codes of abandoned pickers until their results arrive.
  private val retired = java.util.BitSet()

  @Suppress("DEPRECATION")
  private fun saveOriginal(bytes: ByteArray, generation: Long) {
    if (!isCurrent(generation)) return
    pending?.let {
      if (isCurrent(it.generation)) return
      retired.set(requestCode)
      pending = null
    }
    try {
      check(!activity.isFinishing && !activity.isDestroyed && activity.hasWindowFocus())
      val download = OriginalDownload(bytes)
      val next = retired.nextClearBit(requestCode + 1)
      requestCode = if (next < 0x8000) next else retired.nextClearBit(0x4000)
      check(requestCode < 0x8000)
      activity.startActivityForResult(download.intent(), requestCode)
      pending = download
    } catch (_: Exception) {
      finish(generation, ExportOutcome.FAILED)
    }
  }

  fun onResult(code: Int, result: Int, data: Intent?): Boolean {
    if (code in 0x4000 until 0x8000 && retired[code]) {
      retired.clear(code)
      return true
    }
    if (code != requestCode) return false
    val download = pending ?: return false
    pending = null
    val generation = download.generation
    if (!isCurrent(generation)) return true
    val uri = data?.data
    if (result == Activity.RESULT_CANCELED) {
      finish(generation, ExportOutcome.DISMISSED)
    } else if (result != Activity.RESULT_OK || uri == null || uri.scheme != ContentResolver.SCHEME_CONTENT) {
      finish(generation, ExportOutcome.FAILED)
    } else {
      worker.execute {
        val saved = runCatching { download.writeTo(openOutput(uri)) }.isSuccess
        activity.runOnUiThread {
          if (isCurrent(generation)) {
            finish(generation, if (saved) ExportOutcome.COMPLETED else ExportOutcome.FAILED)
          }
        }
      }
    }
    return true
  }

  fun submit(bytes: ByteArray) {
    if (bytes.size < 9) return
    val generation = ByteBuffer.wrap(bytes).long
    if (bytes[8].toInt() == 0) {
      saveOriginal(bytes, generation)
      return
    }
    worker.execute {
      val file = runCatching { prepare(bytes) }.getOrNull()
      activity.runOnUiThread {
        if (!isCurrent(generation)) {
          if (file != null) worker.execute { discard(file) }
          return@runOnUiThread
        }
        val presented = file != null && !activity.isFinishing && !activity.isDestroyed &&
          activity.hasWindowFocus() && present(file)
        if (!presented && file != null) worker.execute { discard(file) }
        finish(generation, if (presented) ExportOutcome.COMPLETED else ExportOutcome.FAILED)
      }
    }
  }

  private fun prepare(bytes: ByteArray): File {
    val root = ExportFiles.root(activity)
    ExportFiles.clean(root, System.currentTimeMillis())
    val nameLength = bytes[8].toInt() and 0xff
    val contentOffset = 9 + nameLength
    require(nameLength > 0 && contentOffset < bytes.size)
    val name = String(bytes, 9, nameLength, Charsets.UTF_8)
    requireNotNull(ExportFiles.mime(name))
    require(root.canonicalFile == root.absoluteFile)
    val directory = File(root, UUID.randomUUID().toString())
    check(directory.mkdirs())
    val file = File(directory, name)
    try {
      if (file.extension == "pdf") {
        ExportPdf.write(String(bytes, contentOffset, bytes.size - contentOffset, Charsets.UTF_8), file)
      } else {
        file.outputStream().use { it.write(bytes, contentOffset, bytes.size - contentOffset) }
      }
    } catch (error: Exception) {
      discard(file)
      throw error
    }
    return file
  }

  private fun present(file: File): Boolean = runCatching {
    val mime = requireNotNull(ExportFiles.mime(file.name))
    check(file.parentFile?.setLastModified(System.currentTimeMillis()) == true)
    val uri = ExportFiles.uri(activity, file)
    activity.startActivity(Intent.createChooser(shareIntent(uri, mime, file.name), null))
  }.isSuccess

  private fun discard(file: File) {
    file.delete()
    file.parentFile?.delete()
  }

  companion object {
    fun shareIntent(uri: Uri, mime: String, name: String): Intent = Intent(Intent.ACTION_SEND).apply {
      type = mime
      putExtra(Intent.EXTRA_STREAM, uri)
      clipData = ClipData.newRawUri(name, uri)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }

    private val worker = Executors.newSingleThreadExecutor { work ->
      Thread(work, "affine-document-export").apply { isDaemon = true }
    }
  }
}

internal object ExportPdf {
  private const val WIDTH = 595
  private const val HEIGHT = 842
  private const val MARGIN = 42
  private const val BODY_WIDTH = WIDTH - 2 * MARGIN
  private const val BODY_HEIGHT = HEIGHT - 2 * MARGIN

  fun write(json: String, file: File) {
    val paragraphs = JSONObject(json).getJSONArray("paragraphs")
    require(paragraphs.length() > 0)
    val pdf = PdfDocument()
    try {
      var pageNumber = 0
      fun startPage(): PdfDocument.Page = pdf.startPage(
        PdfDocument.PageInfo.Builder(WIDTH, HEIGHT, ++pageNumber).create()
      )
      var page = startPage()
      var used = 0
      try {
        for (index in 0 until paragraphs.length()) {
          val paragraph = paragraphs.getJSONObject(index)
          val kind = paragraph.getString("kind")
          val text = paragraph.getString("text")
          if (text.isEmpty()) continue
          val paint = TextPaint(TextPaint.ANTI_ALIAS_FLAG).apply {
            color = Color.BLACK
            textSize = when (kind) {
              "title" -> 24f
              "heading" -> 17f
              "code", "table" -> 10f
              else -> 12f
            }
            typeface = when (kind) {
              "title", "heading" -> Typeface.DEFAULT_BOLD
              "code", "table" -> Typeface.MONOSPACE
              "quote" -> Typeface.create(Typeface.DEFAULT, Typeface.ITALIC)
              else -> Typeface.DEFAULT
            }
          }
          val layout = StaticLayout.Builder.obtain(text, 0, text.length, paint, BODY_WIDTH)
            .setAlignment(Layout.Alignment.ALIGN_NORMAL)
            .setLineSpacing(2f, 1f)
            .build()
          var first = 0
          while (first < layout.lineCount) {
            val top = layout.getLineTop(first)
            var end = first
            while (end < layout.lineCount && layout.getLineTop(end + 1) - top <= BODY_HEIGHT - used) {
              end++
            }
            if (end == first) {
              check(used > 0) { "A line exceeds the PDF page height." }
              pdf.finishPage(page)
              page = startPage()
              used = 0
              continue
            }
            val height = layout.getLineTop(end) - top
            val canvas = page.canvas
            val saved = canvas.save()
            canvas.clipRect(MARGIN, MARGIN + used, WIDTH - MARGIN, MARGIN + used + height)
            canvas.translate(MARGIN.toFloat(), (MARGIN + used - top).toFloat())
            layout.draw(canvas)
            canvas.restoreToCount(saved)
            used += height
            first = end
          }
          used = (used + if (kind == "list") 3 else 9).coerceAtMost(BODY_HEIGHT)
        }
      } finally {
        pdf.finishPage(page)
      }
      file.outputStream().use { pdf.writeTo(it) }
    } finally {
      pdf.close()
    }
  }
}
