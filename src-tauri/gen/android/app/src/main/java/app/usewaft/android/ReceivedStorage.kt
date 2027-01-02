package app.usewaft.android

import android.app.Activity
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import app.tauri.plugin.JSObject
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** Runs `read`, which returns once it found its row: only a whole list says "not there". */
internal inline fun Cursor?.readListing(read: (Cursor) -> Unit) =
  checkNotNull(this) { "Could not list the receive folder" }.use {
    read(it)
    val extras = it.extras
    requireWholeListing(
      extras?.getBoolean(DocumentsContract.EXTRA_LOADING) ?: false,
      extras?.getString(DocumentsContract.EXTRA_ERROR),
    )
  }

internal fun requireWholeListing(loading: Boolean, error: String?) =
  check(!loading && error == null) { "Could not list the whole receive folder" }

/** A finished file can itself be named `photo.jpg.part`, so creation and rename share this lock. */
private val publishing = Any()

internal fun publishFile(part: File, name: String, replace: Boolean): File = synchronized(publishing) {
  val done = File(part.parentFile!!, name)
  // shortcut: another app's file that appears between this look and the rename is still
  // replaced; only Android 9 and older come here, so it goes with them.
  if (!replace && done.exists()) error("$name is already there")
  // On Android a same-folder rename replaces the old file in one step.
  if (!part.renameTo(done)) error("could not rename $name")
  done
}

/** Creates `name`, or `name (2)`, `name (3)`…: an unfinished `.part` file of its own. */
internal fun freeFile(dir: File, name: String): File {
  val stem = name.substringBeforeLast('.')
  val ext = name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
  var file = File(dir, name)
  var n = 2
  while (!synchronized(publishing) { file.createNewFile() }) {
    file = File(dir, "$stem ($n)$ext")
    n++
  }
  return file
}

/** A provider may change a document's URI on rename, or return null on failure. */
internal fun <T : Any> publishDocument(
  part: T,
  old: T?,
  name: String,
  rename: (T, String) -> T?,
  delete: (T) -> Unit,
): T {
  val aside = old?.let { rename(it, asideName(name)) ?: error("could not replace $name") }
  val done = try {
    rename(part, name) ?: error("could not rename $name")
  } catch (e: Exception) {
    if (aside != null && runCatching { rename(aside, name) }.getOrNull() == null) {
      throw IllegalStateException("Could not restore $name. Look for ${asideName(name)} in the receive folder.", e)
    }
    throw e
  }
  if (aside != null) {
    try {
      delete(aside)
    } catch (_: Exception) {
      // The new document is already published.
    }
  }
  return done
}

private fun asideName(name: String) = "$name.waft-replaced"

/**
 * Where received files go, and the folders the user picks: MediaStore
 * Downloads (Android 10+), the public Downloads folder (Android 9 and older),
 * or a picked folder (a SAF tree). Each file is written unfinished through a
 * descriptor handed to Rust, then published under its name or deleted. Its
 * calls block on the content resolver: run them off the main thread.
 */
internal class ReceivedStorage(private val app: Context) {
  /**
   * The files inside a picked folder (a tree URI) as SendItems named by their
   * path ("Trip/sub/a.jpg"), each read through its own document URI. The
   * tree's persisted grant covers them, so an Outbox send can read them later.
   */
  fun listTree(treeUri: String): JSONArray {
    val tree = Uri.parse(treeUri)
    val rootId = DocumentsContract.getTreeDocumentId(tree)
    val root = DocumentsContract.buildDocumentUriUsingTree(tree, rootId)
    var top = "Folder"
    app.contentResolver.query(root, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)
      ?.use { if (it.moveToFirst()) it.getString(0)?.let { name -> top = plain(name) } }
    val columns = arrayOf(
      DocumentsContract.Document.COLUMN_DOCUMENT_ID,
      DocumentsContract.Document.COLUMN_DISPLAY_NAME,
      DocumentsContract.Document.COLUMN_MIME_TYPE,
      DocumentsContract.Document.COLUMN_SIZE,
      DocumentsContract.Document.COLUMN_FLAGS,
    )
    val items = JSONArray()
    // Depth rides along: a provider that loops a folder into itself, or a
    // huge tree, must end in an error instead of running out of memory.
    val pending = ArrayDeque(listOf(Triple(rootId, top, 0)))
    var seen = 0
    while (pending.isNotEmpty()) {
      val (id, path, depth) = pending.removeFirst()
      val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, id)
      val files = mutableListOf<Pair<String, JSONObject>>()
      app.contentResolver.query(children, columns, null, null, null)?.use { c ->
        while (c.moveToNext()) {
          if (++seen > TREE_MAX_ENTRIES) error(TREE_TOO_BIG)
          val childId = c.getString(0) ?: continue
          val name = c.getString(1)?.let(::plain)?.takeIf { it != "." && it != ".." } ?: continue
          if (c.getString(2) == DocumentsContract.Document.MIME_TYPE_DIR) {
            if (depth + 1 > TREE_MAX_DEPTH) error(TREE_TOO_BIG)
            pending.add(Triple(childId, "$path/$name", depth + 1))
            continue
          }
          // A Google Doc and the like has no bytes to open: sending it would fail the lot.
          if (c.getInt(4) and DocumentsContract.Document.FLAG_VIRTUAL_DOCUMENT != 0) continue
          val uri = DocumentsContract.buildDocumentUriUsingTree(tree, childId)
          val source = JSONObject().put("kind", "path").put("path", uri.toString())
          files.add(
            name to JSONObject()
              .put("name", "$path/$name")
              .put("size", if (c.isNull(3)) 0L else c.getLong(3))
              .put("source", source),
          )
        }
      }
      // By name, as desktop lists a folder.
      files.sortedBy { it.first.lowercase() }.forEach { items.put(it.second) }
    }
    return items
  }

  /** A name the core accepts as one path part. */
  private fun plain(name: String) = name.replace('/', '_').replace('\\', '_')

  /**
   * Whether Waft saved `uri`: a Downloads entry Waft owns, or a document in a
   * folder the user gave Waft write access to (the receive folder).
   */
  private fun savedByWaft(uri: Uri): Boolean {
    if (uri.authority == MediaStore.AUTHORITY) {
      // Before Android 10 receives are file:// and never reach here.
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
      val columns = arrayOf(MediaStore.MediaColumns.OWNER_PACKAGE_NAME)
      return app.contentResolver.query(uri, columns, null, null, null)?.use { cursor ->
        cursor.moveToFirst() && cursor.getString(0) == app.packageName
      } ?: false
    }
    val tree = try {
      DocumentsContract.buildTreeDocumentUri(uri.authority, DocumentsContract.getTreeDocumentId(uri))
    } catch (_: IllegalArgumentException) {
      return false // Not inside a picked folder.
    }
    return app.contentResolver.persistedUriPermissions.any { it.uri == tree && it.isWritePermission }
  }

  /** Opens what a receive saved; Android can't "reveal" it in a file manager. */
  fun open(activity: Activity, received: String) {
    val uri = Uri.parse(received)
    // The Downloads collection itself, and the file:// results of Android 9 and
    // older, can't be viewed: the Downloads app shows them.
    val downloads = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)
    // Spelled out like `DOWNLOADS` in android.rs: `MediaStore.Downloads` needs API 29.
    val intent = if (uri.scheme != "content" || received == "content://media/external/downloads") {
      downloads
    } else {
      // A picked folder arrives as a bare tree URI: view its root document.
      val target = if (uri.pathSegments.size == 2 && uri.pathSegments[0] == "tree") {
        DocumentsContract.buildDocumentUriUsingTree(uri, DocumentsContract.getTreeDocumentId(uri))
      } else {
        uri
      }
      // The webview names the link: grant read access only to what Waft saved.
      if (!savedByWaft(target)) error("not a file Waft received: $received")
      Intent(Intent.ACTION_VIEW)
        .setDataAndType(target, app.contentResolver.getType(target))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    try {
      activity.startActivity(intent)
    } catch (e: ActivityNotFoundException) {
      // No app views this type. The Downloads app only helps for a download.
      if (uri.authority != MediaStore.AUTHORITY) throw e
      activity.startActivity(downloads)
    }
  }

  /**
   * Creates an unfinished received file and opens a descriptor to write it
   * through: pending in Downloads (hidden until finished), or `name.part` in
   * a picked folder. Nothing is staged in app storage. With `args.kept`, the
   * unfinished file an earlier receive left is reopened to append instead,
   * and `held` says how much it has. Rust takes ownership of `fd`.
   */
  fun create(args: CreateArgs): JSObject {
    val (target, pfd) = args.kept?.let { reopen(Uri.parse(it)) } ?: create(args.name, args.treeUri).let { target ->
      target to (app.contentResolver.openFileDescriptor(target, "w")
        ?: error("could not open ${args.name}"))
    }
    val response = JSObject()
    response.put("held", pfd.statSize.coerceAtLeast(0))
    response.put("fd", pfd.detachFd())
    response.put("uri", target.toString())
    return response
  }

  /**
   * The received file named `args.name`, opened for reading, so the core can
   * tell whether an arriving file is the same one: a descriptor, its URI and
   * size. Empty when there is none, or it can't be read.
   */
  fun read(args: CreateArgs): JSObject {
    val response = JSObject()
    try {
      val uri = received(args)
      val pfd = uri?.let { app.contentResolver.openFileDescriptor(it, "r") }
      if (uri != null && pfd != null) {
        response.put("len", pfd.statSize.coerceAtLeast(0))
        response.put("fd", pfd.detachFd())
        response.put("uri", uri.toString())
      }
    } catch (e: Exception) {
      // Unreadable reads as different: the core asks as usual.
    }
    return response
  }

  /**
   * Where the received file `args.name` ("Trip/a.jpg") is, in Downloads or the
   * picked folder, so the core can ask keep both or replace. Downloads on
   * Android 11+ only lists files this app saved; others read as absent.
   */
  fun received(args: CreateArgs): Uri? {
    val folders = args.name.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = args.name.substringAfterLast('/')
    return when {
      args.treeUri != null -> find(Uri.parse(args.treeUri), args.name)
      Build.VERSION.SDK_INT >= 29 -> downloadsEntry(name, folders)
      else -> File(legacyDownloads(folders), name).takeIf { it.exists() }?.let { Uri.fromFile(it) }
    }
  }

  /**
   * The unfinished file `uri` opened to append, or null when it's gone or its
   * provider can't append; then it's deleted where it can be, and the file
   * starts afresh.
   */
  private fun reopen(uri: Uri): Pair<Uri, ParcelFileDescriptor>? {
    val resolver = app.contentResolver
    try {
      val pfd = resolver.openFileDescriptor(uri, "wa")
      // A pipe or socket has no size to carry on from.
      if (pfd != null && pfd.statSize >= 0) return uri to pfd
      pfd?.close()
    } catch (e: Exception) {}
    try {
      when {
        uri.scheme == "file" -> File(uri.path!!).delete()
        uri.authority == MediaStore.AUTHORITY -> resolver.delete(uri, null, null)
        else -> DocumentsContract.deleteDocument(resolver, uri)
      }
    } catch (e: Exception) {}
    return null
  }

  private fun create(path: String, treeUri: String?): Uri {
    val resolver = app.contentResolver
    // "Trip/a.jpg": a file inside a sent folder.
    val folders = path.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = path.substringAfterLast('/')
    val extension = name.substringAfterLast('.', "").lowercase()
    val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
      ?: "application/octet-stream"
    return when {
      treeUri != null -> {
        val tree = Uri.parse(treeUri)
        val attempt = {
          val dir = folderAt(tree, folders, create = true) ?: error("could not create $path")
          DocumentsContract.createDocument(resolver, dir, "application/octet-stream", "$name.part")
            ?: error("could not create $path")
        }
        try {
          attempt()
        } catch (e: Exception) {
          // A cached folder may have been deleted or moved meanwhile: forget
          // this tree's folders and look them up afresh, once.
          forgetFolders(tree)
          attempt()
        }
      }
      Build.VERSION.SDK_INT >= 29 -> {
        val values = ContentValues().apply {
          put(MediaStore.Downloads.DISPLAY_NAME, name)
          put(MediaStore.Downloads.MIME_TYPE, mime)
          put(MediaStore.Downloads.IS_PENDING, 1)
          if (folders.isNotEmpty()) {
            put(MediaStore.Downloads.RELATIVE_PATH, (listOf(Environment.DIRECTORY_DOWNLOADS) + folders).joinToString("/"))
          }
        }
        resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
      }
      else -> {
        // Android 9 and older: the public folder, with WRITE_EXTERNAL_STORAGE.
        val dir = legacyDownloads(folders)
        dir.mkdirs()
        Uri.fromFile(freeFile(dir, "$name.part"))
      }
    } ?: error("could not create $path")
  }

  /** Publishes a written file under its real name, or deletes an unfinished one. */
  fun finish(args: FinishArgs): Uri {
    val resolver = app.contentResolver
    val uri = Uri.parse(args.uri)
    val folders = args.name.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = args.name.substringAfterLast('/')
    // With `replace`, a file already there is one the user chose to replace.
    when {
      uri.scheme == "file" -> {
        val part = File(uri.path!!)
        if (!args.keep) {
          part.delete()
          return uri
        }
        return Uri.fromFile(publishFile(part, name, args.replace))
      }
      uri.authority == MediaStore.AUTHORITY -> {
        if (!args.keep) {
          resolver.delete(uri, null, null)
          return uri
        }
        // The entry being replaced moves aside until ours is published, so a
        // failed publish leaves it as it was. Another app's entry can't be
        // renamed: then ours keeps the name Android gives it.
        val old = downloadsEntry(name, folders)
        if (!args.replace && old != null) error("${args.name} is already there")
        val aside = old?.takeIf { renameEntry(it, asideName(name)) }
        try {
          val published = resolver.update(uri, ContentValues().apply {
            put(MediaStore.Downloads.IS_PENDING, 0)
            put(MediaStore.Downloads.DISPLAY_NAME, name)
          }, null, null)
          if (published == 0) error("could not save ${args.name}")
        } catch (e: Exception) {
          if (aside != null && !renameEntry(aside, name)) {
            throw IllegalStateException("Could not restore $name. Look for ${asideName(name)} in Downloads.", e)
          }
          throw e
        }
        aside?.let { runCatching { resolver.delete(it, null, null) } }
        return uri
      }
      else -> {
        if (!args.keep) {
          DocumentsContract.deleteDocument(resolver, uri)
          return uri
        }
        val old = args.treeUri?.let { find(Uri.parse(it), args.name) }
        if (!args.replace && old != null) error("${args.name} is already there")
        return publishDocument(uri, old, name,
          rename = { doc, to -> DocumentsContract.renameDocument(resolver, doc, to) },
          delete = { DocumentsContract.deleteDocument(resolver, it) },
        )
      }
    }
  }

  /** Renames a Downloads entry Waft owns; false when Android refuses (another app's). */
  private fun renameEntry(uri: Uri, name: String): Boolean = try {
    app.contentResolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.DISPLAY_NAME, name) }, null, null) > 0
  } catch (e: Exception) {
    false
  }

  /** Downloads on Android 9 and older: the public folder, with WRITE_EXTERNAL_STORAGE. */
  @Suppress("DEPRECATION")
  private fun legacyDownloads(folders: List<String>): File =
    File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), folders.joinToString("/"))

  /** The finished Downloads entry `name` in `folders` (pending ones aren't listed), or null. */
  private fun downloadsEntry(name: String, folders: List<String>): Uri? {
    if (Build.VERSION.SDK_INT < 29) return null
    val relative = (listOf(Environment.DIRECTORY_DOWNLOADS) + folders).joinToString("/") + "/"
    app.contentResolver.query(
      MediaStore.Downloads.EXTERNAL_CONTENT_URI,
      arrayOf(MediaStore.Downloads._ID),
      "${MediaStore.Downloads.DISPLAY_NAME} = ? AND ${MediaStore.Downloads.RELATIVE_PATH} = ?",
      arrayOf(name, relative),
      null,
    ).readListing { cursor ->
      if (cursor.moveToFirst()) {
        return ContentUris.withAppendedId(MediaStore.Downloads.EXTERNAL_CONTENT_URI, cursor.getLong(0))
      }
    }
    return null
  }

  /** The document at `path` ("Trip/a.jpg") in `tree`, or null. */
  private fun find(tree: Uri, path: String): Uri? {
    val parts = path.split('/').filter { it.isNotEmpty() }
    val dir = folderAt(tree, parts.dropLast(1), create = false) ?: return null
    val name = parts.lastOrNull() ?: return dir
    // shortcut: the file itself is still found by listing its folder, once per
    // lookup; cache that listing if thousands of files in one folder stay slow.
    return child(tree, dir, name, folder = false)
  }

  /**
   * Folder documents by tree and path, for a minute: each file of a big received
   * folder would otherwise list every folder above it again, three times. At
   * most [FOLDER_CACHE_MAX] entries, so a receive of many folders can't grow it.
   */
  private val folderCache = java.util.concurrent.ConcurrentHashMap<String, Pair<Uri, Long>>()

  private fun cacheFolder(key: String, folder: Uri, now: Long) {
    if (folderCache.size >= FOLDER_CACHE_MAX) {
      folderCache.values.removeIf { now - it.second >= FOLDER_CACHE_MS }
      if (folderCache.size >= FOLDER_CACHE_MAX) folderCache.clear()
    }
    folderCache[key] = folder to now
  }

  private fun forgetFolders(tree: Uri) = folderCache.keys.removeIf { it.startsWith("$tree|") }

  /** The folder at `path` (["Trip", "sub"]) in `tree`, created when `create`, or null. */
  private fun folderAt(tree: Uri, path: List<String>, create: Boolean): Uri? {
    var at = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
    for (i in path.indices) {
      val key = "$tree|" + path.subList(0, i + 1).joinToString("/")
      val now = SystemClock.elapsedRealtime()
      val cached = folderCache[key]?.takeIf { now - it.second < FOLDER_CACHE_MS }?.first
      at = cached ?: run {
        val next = if (create) childFolder(tree, at, path[i]) else child(tree, at, path[i], folder = true)
        next?.also { cacheFolder(key, it, now) }
      } ?: return null
    }
    return at
  }

  /** The folder or file `name` inside `parent` (a document in `tree`), or null. */
  private fun child(tree: Uri, parent: Uri, name: String, folder: Boolean): Uri? {
    val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getDocumentId(parent))
    val columns = arrayOf(
      DocumentsContract.Document.COLUMN_DOCUMENT_ID,
      DocumentsContract.Document.COLUMN_DISPLAY_NAME,
      DocumentsContract.Document.COLUMN_MIME_TYPE,
    )
    app.contentResolver.query(children, columns, null, null, null).readListing { cursor ->
      while (cursor.moveToNext()) {
        val isFolder = cursor.getString(2) == DocumentsContract.Document.MIME_TYPE_DIR
        if (cursor.getString(1) == name && isFolder == folder) {
          return DocumentsContract.buildDocumentUriUsingTree(tree, cursor.getString(0))
        }
      }
    }
    return null
  }

  /** The folder `name` inside `parent` (a document in `tree`), created if missing. */
  private fun childFolder(tree: Uri, parent: Uri, name: String): Uri =
    child(tree, parent, name, folder = true)
      ?: DocumentsContract.createDocument(app.contentResolver, parent, DocumentsContract.Document.MIME_TYPE_DIR, name)
      ?: error("could not create folder $name")

  private companion object {
    /** A picked folder past these is refused rather than read into memory. */
    const val TREE_MAX_DEPTH = 64
    const val TREE_MAX_ENTRIES = 50_000
    const val TREE_TOO_BIG = "That folder is too big or too deep to send. Pick a smaller one."

    const val FOLDER_CACHE_MAX = 512
    const val FOLDER_CACHE_MS = 60_000L
  }
}
