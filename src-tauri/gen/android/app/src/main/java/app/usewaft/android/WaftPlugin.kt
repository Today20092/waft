package app.usewaft.android

import android.app.Activity
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.ContentUris
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.Typeface
import android.util.Base64
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import androidx.core.view.WindowCompat
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.PermissionState
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

@InvokeArg
class PickArgs {
  var media: Boolean = false
}

@InvokeArg
class ShareTextArgs {
  var text: String = ""
}

@InvokeArg
class PushArgs {
  var enabled: Boolean = false
}

@InvokeArg
class ActiveArgs {
  var active: Boolean = false
  var transfer: Boolean = false
  /** `active` without a push wake's window: what to remember across an update. */
  var steady: Boolean = false
}

@InvokeArg
class ProgressArgs {
  var title: String = ""
  var body: String = ""
  var done: Long = 0
  var total: Long = 0
}

@InvokeArg
class ThemeArgs {
  var theme: String = "system"
}

@InvokeArg
class OpenArgs {
  lateinit var uri: String
}

@InvokeArg
class CreateArgs {
  lateinit var name: String
  var treeUri: String? = null
  /** An unfinished file from an earlier receive to carry on, by URI. */
  var kept: String? = null
}

@InvokeArg
class FinishArgs {
  lateinit var uri: String
  lateinit var name: String
  var treeUri: String? = null
  var keep: Boolean = false
}

// Direct Share shortcut ids and category (res/xml/shortcuts.xml).
private const val SHARE_PREFIX = "contact:"
private const val SHARE_CATEGORY = "app.usewaft.android.category.SHARE_TARGET"

/** The desktop updater's feed; its `version` is the newest stable release. */
private const val FEED = "https://github.com/Today20092/waft/releases/latest/download/latest.json"

@InvokeArg
class InstallApkArgs {
  lateinit var path: String
}

@InvokeArg
class PermissionArgs {
  /** "notifications" or "localNetwork". */
  lateinit var permission: String
}

/**
 * Android services for the Rust shell (`src-tauri/src/android.rs`): network
 * changes, shares from other apps, system pickers, saving and opening received
 * files, and the background presence service.
 */
// The annotation must sit on the class: R8 keeps only classes that carry it.
// Its permissions let Tauri remember a refusal, and so tell "ask" from "blocked".
@TauriPlugin(
  permissions = [
    Permission(strings = ["android.permission.POST_NOTIFICATIONS"], alias = "notifications"),
    Permission(strings = ["android.permission.ACCESS_LOCAL_NETWORK"], alias = "localNetwork"),
    // Hosting the offline network: Android 13+ asks for nearby Wi-Fi devices, older ones for location.
    Permission(strings = ["android.permission.NEARBY_WIFI_DEVICES"], alias = "nearbyWifi"),
    Permission(
      strings = ["android.permission.ACCESS_FINE_LOCATION", "android.permission.ACCESS_COARSE_LOCATION"],
      alias = "location",
    ),
  ]
)
class WaftPlugin(private val activity: Activity) : Plugin(activity) {
  /** Implemented in Rust; tells the iroh endpoint the network changed. */
  private external fun nativeNetworkChanged()

  /** Implemented in Rust; a JSON array of SendItems another app shared. */
  private external fun nativeItemsShared(json: String, to: String?)

  /** Implemented in Rust; a `waft://` link another app opened. */
  private external fun nativeLinkOpened(url: String)

  /** Implemented in Rust; whether a VPN takes the local network (Nearby can't work then). */
  private external fun nativeVpnTakesLan(takes: Boolean)

  /** Implemented in Rust; whether the app is on screen (it skips notifications then). */
  private external fun nativeForeground(foreground: Boolean)

  /** Implemented in Rust; Android or the user stopped the offline network. */
  private external fun nativeHotspotStopped()

  /**
   * The process, not the Activity: the core outlives the Activity once Waft is
   * swiped from Recents, and push wakes, the background service and file work
   * then still run (#489). Only pickers, permission dialogs and the window use
   * [activity].
   */
  private val app = activity.applicationContext

  private val handler = Handler(Looper.getMainLooper())

  /** Tells the core the network changed; run by the process-wide [NetworkWatch]. */
  internal fun notifyNetworkNow() {
    nativeVpnTakesLan(vpnTakesLan())
    nativeNetworkChanged()
    Push.sync(app)
  }

  /**
   * Android drops multicast packets without this lock, which silences Nearby
   * (mDNS) and LocalSend discovery. Held while Waft is on screen, whether or
   * not `PresenceService` runs (it holds its own in the background).
   */
  private val multicastLock by lazy {
    app.getSystemService(WifiManager::class.java)
      ?.createMulticastLock("waft-foreground")
      ?.apply { setReferenceCounted(false) }
  }

  private fun holdMulticast(hold: Boolean) {
    val lock = multicastLock ?: return
    if (hold && !lock.isHeld) lock.acquire()
    if (!hold && lock.isHeld) lock.release()
  }

  override fun load(webView: WebView) {
    WakeService.coreRunning = true
    NetworkWatch.start(this, app)
    // Loaded once the activity is already on screen, after its first onResume.
    nativeForeground(true)
    holdMulticast(true)
    localNetwork = granted(LOCAL_NETWORK)
    handleShare(activity.intent)
  }

  override fun onDestroy(activity: AppCompatActivity) {
    holdMulticast(false)
    // The network watch stays: the core outlives the Activity (swiped from
    // Recents) and must still hear of Wi-Fi and mobile data switches.
    if (hotspot != null) {
      hotspot?.close()
      hotspot = null
      nativeHotspotStopped()
    }
  }

  /**
   * Whether a VPN routes everything, or the Wi-Fi's own subnet, through its
   * tunnel: multicast then never reaches the LAN, and Android lets an app out
   * only when the VPN allows bypassing it.
   */
  private fun vpnTakesLan(): Boolean {
    val cm = app.getSystemService(ConnectivityManager::class.java)
    val networks = cm.allNetworks.mapNotNull { n -> cm.getNetworkCapabilities(n)?.let { n to it } }
    val vpn = networks.firstOrNull { it.second.hasTransport(NetworkCapabilities.TRANSPORT_VPN) }
      ?: return false
    val wifi = networks.firstOrNull {
      it.second.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
        !it.second.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
    } ?: return false
    val wifiAddrs = cm.getLinkProperties(wifi.first)?.linkAddresses.orEmpty().map { it.address }
    val routes = cm.getLinkProperties(vpn.first)?.routes.orEmpty()
    return routes.any { r -> r.isDefaultRoute || wifiAddrs.any { r.matches(it) } }
  }

  private fun networkChanged() = NetworkWatch.changed()

  override fun onNewIntent(intent: Intent) = handleShare(intent)

  private fun handleShare(intent: Intent?) {
    val data = intent?.data
    val isLink = data?.scheme == "waft" || (data?.scheme == "https" && data.host == "usewaft.app")
    if (intent?.action == Intent.ACTION_VIEW && isLink) {
      val url = intent.data.toString()
      intent.action = null
      nativeLinkOpened(url)
      return
    }
    val streams = when (intent?.action) {
      Intent.ACTION_SEND ->
        listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
      Intent.ACTION_SEND_MULTIPLE ->
        IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
          .orEmpty()
      else -> return
    }
    // Some apps put what they share only in clipData (the share sheet's preview).
    val clip = intent.clipData
    val clipUris = clip?.let { c -> (0 until c.itemCount).mapNotNull { c.getItemAt(it).uri } }.orEmpty()
    val shared = streams.ifEmpty { clipUris }
    // Any app can send this intent: a file:// URI would be read with Waft's own
    // permissions, its private files included. Real shares are content URIs.
    // A link to one of Waft's own providers would be read with Waft's rights too.
    val uris = shared.filter { it.scheme == ContentResolver.SCHEME_CONTENT && !isOwnProvider(it) }
    // Picked one of my devices in the share sheet (Direct Share): send straight there.
    // Only a shortcut Waft published counts, or any app could name any contact.
    val to = intent.getStringExtra(ShortcutManagerCompat.EXTRA_SHORTCUT_ID)
      ?.takeIf { id -> ShortcutManagerCompat.getDynamicShortcuts(app).any { it.id == id } }
      ?.removePrefix(SHARE_PREFIX)
    // Handled: a configuration change must not deliver it again.
    intent.action = null
    // A shared grant ends with the process: keep it if the sharing app allows,
    // so a send waiting in the Outbox can still read it after a restart.
    uris.forEach(::keepAccess)
    val items = uris.mapNotNull(::describe).toMutableList()
    // Text or a link (Chrome's Share): sent as a text file, as pasted text is (#142).
    if (uris.isEmpty()) {
      val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        ?: clip?.let { c -> (0 until c.itemCount).firstNotNullOfOrNull { c.getItemAt(it).text?.toString() } }
      if (!text.isNullOrBlank()) items.add(textItem(text))
    }
    if (items.isNotEmpty()) nativeItemsShared(JSONArray(items).toString(), to)
  }

  /** Shared text as the core's SendItem JSON, named like pasted text (`useSender.addText`). */
  private fun textItem(text: String): JSONObject {
    val source = JSONObject().put("kind", "text").put("text", text)
    return JSONObject()
      .put("name", "Text.txt")
      .put("size", text.toByteArray(Charsets.UTF_8).size.toLong())
      .put("source", source)
  }

  /** Read access to `uri` across restarts, where its provider grants that. */
  private fun keepAccess(uri: Uri) {
    try {
      app.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
    } catch (_: SecurityException) {
      // Not persistable (most shares, older photo picker): readable while the app runs.
    }
  }

  private fun isOwnProvider(uri: Uri): Boolean {
    val authority = uri.authority ?: return false
    return app.packageManager.resolveContentProvider(authority, 0)?.packageName == app.packageName
  }

  /**
   * A content URI as the core's SendItem JSON, or null when its provider
   * refuses or throws: another app's broken or revoked URI must not crash Waft.
   */
  private fun describe(uri: Uri): JSONObject? {
    var name = uri.lastPathSegment ?: "file"
    var size = 0L
    val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
    try {
      app.contentResolver.query(uri, columns, null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) {
          cursor.getString(0)?.let { name = it }
          if (!cursor.isNull(1)) size = cursor.getLong(1)
        }
      }
    } catch (e: Exception) {
      android.util.Log.w("waft", "cannot read a shared file: ${e.javaClass.simpleName}")
      return null
    }
    val source = JSONObject().put("kind", "path").put("path", uri.toString())
    return JSONObject().put("name", name).put("size", size).put("source", source)
  }

  /** My devices and favourites as Direct Share targets, in order: Android lists them in its share sheet. */
  @Command
  fun setShareTargets(invoke: Invoke) {
    val targets = invoke.getArgs().getJSONArray("targets")
    val max = ShortcutManagerCompat.getMaxShortcutCountPerActivity(app)
    val shortcuts = (0 until minOf(targets.length(), max)).map { i ->
      val t = targets.getJSONObject(i)
      val id = t.getString("id")
      val name = t.getString("name")
      ShortcutInfoCompat.Builder(app, SHARE_PREFIX + id)
        .setShortLabel(name)
        .setLongLived(true)
        .setRank(i)
        .setIcon(IconCompat.createWithAdaptiveBitmap(shareIcon(name, t.optString("photo"))))
        .setCategories(setOf(SHARE_CATEGORY))
        .setIntent(Intent(Intent.ACTION_DEFAULT, null, app, MainActivity::class.java))
        .build()
    }
    try {
      ShortcutManagerCompat.setDynamicShortcuts(app, shortcuts)
    } catch (e: Exception) {
      // Rate-limited or refused: the share sheet keeps the last ones.
    }
    invoke.resolve()
  }

  /** The contact's photo, else their initial on a soft fill, as an adaptive icon (108 dp art, 72 dp shown). */
  private fun shareIcon(name: String, photo: String): Bitmap {
    val size = 216
    val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val picture = photo.substringAfter("base64,", "").takeIf { it.isNotEmpty() }?.let {
      runCatching { Base64.decode(it, Base64.DEFAULT) }.getOrNull()
    }?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
    if (picture != null) {
      canvas.drawBitmap(picture, null, Rect(0, 0, size, size), Paint(Paint.FILTER_BITMAP_FLAG))
      return bitmap
    }
    val fills = intArrayOf(0xFFFECDD3.toInt(), 0xFFFDE68A.toInt(), 0xFFA7F3D0.toInt(), 0xFFBAE6FD.toInt(), 0xFFDDD6FE.toInt(), 0xFFD9F99D.toInt())
    canvas.drawColor(fills[name.sumOf { it.code } % fills.size])
    val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
      color = 0xFF1E1B4B.toInt()
      textSize = size * 0.3f
      textAlign = Paint.Align.CENTER
      typeface = Typeface.DEFAULT_BOLD
    }
    // The first code point, so an emoji isn't cut in half.
    val trimmed = name.trim()
    val initial = if (trimmed.isEmpty()) "?" else trimmed.substring(0, trimmed.offsetByCodePoints(0, 1)).uppercase()
    canvas.drawText(initial, size / 2f, size / 2f - (text.ascent() + text.descent()) / 2, text)
    return bitmap
  }

  @Command
  fun pickFiles(invoke: Invoke) {
    val args = invoke.parseArgs(PickArgs::class.java)
    val intent = if (args.media) {
      ActivityResultContracts.PickMultipleVisualMedia()
        .createIntent(activity, PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
    } else {
      Intent(Intent.ACTION_OPEN_DOCUMENT)
        .addCategory(Intent.CATEGORY_OPENABLE)
        .setType("*/*")
        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
    }
    startActivityForResult(invoke, intent, "pickedFiles")
  }

  @ActivityCallback
  fun pickedFiles(invoke: Invoke, result: ActivityResult) {
    val data = result.data
    val uris = if (result.resultCode != Activity.RESULT_OK || data == null) {
      emptyList()
    } else {
      data.clipData?.let { clip -> (0 until clip.itemCount).map { clip.getItemAt(it).uri } }
        ?: listOfNotNull(data.data)
    }
    // Keep read access across restarts so an Outbox send can still read them.
    uris.forEach(::keepAccess)
    val items = uris.mapNotNull(::describe)
    if (uris.isNotEmpty() && items.isEmpty()) return invoke.reject(UNREADABLE)
    val response = JSObject()
    response.put("items", JSONArray(items))
    invoke.resolve(response)
  }

  @Command
  fun pickDirectory(invoke: Invoke) {
    startActivityForResult(invoke, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), "pickedDirectory")
  }

  @ActivityCallback
  fun pickedDirectory(invoke: Invoke, result: ActivityResult) {
    val uri = result.data?.data?.takeIf { result.resultCode == Activity.RESULT_OK }
    try {
      uri?.let {
        app.contentResolver.takePersistableUriPermission(
          it,
          Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
        )
      }
    } catch (e: SecurityException) {
      // A provider that won't grant lasting access: a later receive or send would fail.
      return invoke.reject("Waft can't keep access to that folder. Pick another one.")
    }
    val response = JSObject()
    response.put("uri", uri?.toString())
    invoke.resolve(response)
  }

  /**
   * The files inside a picked folder (a tree URI) as SendItems named by their
   * path ("Trip/sub/a.jpg"), each read through its own document URI. The
   * tree's persisted grant covers them, so an Outbox send can read them later.
   */
  @Command
  fun listTree(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    try {
      val tree = Uri.parse(args.uri)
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
      val response = JSObject()
      response.put("items", items)
      invoke.resolve(response)
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not read ${args.uri}")
    }
  }

  /** A name the core accepts as one path part. */
  private fun plain(name: String) = name.replace('/', '_').replace('\\', '_')

  /**
   * The newest version in the release feed, for installs Play doesn't update,
   * with the APK and its SHA-256 hash when the feed names them. Resolves with
   * no `version` for a Play install. Reads off the main thread.
   */
  @Command
  fun latestVersion(invoke: Invoke) {
    val installer = try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
        app.packageManager.getInstallSourceInfo(app.packageName).installingPackageName
      else @Suppress("DEPRECATION") app.packageManager.getInstallerPackageName(app.packageName)
    } catch (e: Exception) {
      null
    }
    // Play and Obtainium update the app themselves; a Download toast would only nag.
    if (installer == "com.android.vending" || installer?.startsWith("dev.imranr.obtainium") == true) {
      invoke.resolve(JSObject())
      return
    }
    io.execute {
      try {
        val connection = java.net.URL(FEED).openConnection() as java.net.HttpURLConnection
        connection.connectTimeout = 10_000
        connection.readTimeout = 10_000
        val body = connection.inputStream.bufferedReader().use { it.readText() }
        val feed = JSONObject(body)
        val response = JSObject()
        response.put("version", feed.getString("version"))
        feed.optJSONObject("android")?.let { apk ->
          response.put("apkUrl", apk.getString("url"))
          response.put("sha256", apk.getString("sha256"))
        }
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not read the release feed")
      }
    }
  }

  /**
   * Installs a downloaded, checked update APK (`SelfUpdate`). Without the
   * permission to install apps, opens its setting first and goes on when the
   * user comes back. Resolves once Android answers, never rejects.
   */
  @Command
  fun installApk(invoke: Invoke) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !app.packageManager.canRequestPackageInstalls()) {
      val setting = Intent(
        android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
        Uri.parse("package:${app.packageName}"),
      )
      startActivityForResult(invoke, setting, "installPermission")
      return
    }
    installChecked(invoke)
  }

  @ActivityCallback
  fun installPermission(invoke: Invoke, result: ActivityResult) {
    // The setting answers RESULT_CANCELED either way: ask the permission itself.
    val allowed = Build.VERSION.SDK_INT < Build.VERSION_CODES.O || app.packageManager.canRequestPackageInstalls()
    if (!allowed) return invoke.resolve(SelfUpdate.answer("denied"))
    installChecked(invoke)
  }

  private fun installChecked(invoke: Invoke) {
    val args = invoke.parseArgs(InstallApkArgs::class.java)
    io.execute { SelfUpdate.install(app, File(args.path), invoke) }
  }

  /** Hands a link to another app through Android's share sheet. */
  @Command
  fun shareText(invoke: Invoke) {
    val args = invoke.parseArgs(ShareTextArgs::class.java)
    val send = Intent(Intent.ACTION_SEND)
      .setType("text/plain")
      .putExtra(Intent.EXTRA_TEXT, args.text)
    activity.startActivity(Intent.createChooser(send, null))
    invoke.resolve()
  }

  /** Opens a content URI to send; Rust takes ownership of the descriptor. */
  @Command
  fun openFile(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    try {
      val pfd = app.contentResolver.openFileDescriptor(Uri.parse(args.uri), "r")
        ?: error("could not open ${args.uri}")
      val response = JSObject()
      response.put("fd", pfd.detachFd())
      invoke.resolve(response)
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not open ${args.uri}")
    }
  }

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
  @Command
  fun openReceived(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    val uri = Uri.parse(args.uri)
    // The Downloads collection itself, and the file:// results of Android 9 and
    // older, can't be viewed: the Downloads app shows them.
    val downloads = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)
    try {
      // Spelled out like `DOWNLOADS` in android.rs: `MediaStore.Downloads` needs API 29.
      val intent = if (uri.scheme != "content" || args.uri == "content://media/external/downloads") {
        downloads
      } else {
        // A picked folder arrives as a bare tree URI: view its root document.
        val target = if (uri.pathSegments.size == 2 && uri.pathSegments[0] == "tree") {
          DocumentsContract.buildDocumentUriUsingTree(uri, DocumentsContract.getTreeDocumentId(uri))
        } else {
          uri
        }
        // The webview names the link: grant read access only to what Waft saved.
        if (!savedByWaft(target)) error("not a file Waft received: ${args.uri}")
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
      invoke.resolve()
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not open ${args.uri}")
    }
  }

  /**
   * Creates an unfinished received file and hands Rust a descriptor to write
   * it through: pending in Downloads (hidden until finished), or `name.part`
   * in a picked folder. Nothing is staged in app storage. With `kept`, the
   * unfinished file an earlier receive left is reopened to append instead,
   * and `held` says how much it has.
   */
  @Command
  fun createReceived(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute {
      try {
        val (target, pfd) = args.kept?.let { reopen(Uri.parse(it)) } ?: create(args).let { target ->
          target to (app.contentResolver.openFileDescriptor(target, "w")
            ?: error("could not open ${args.name}"))
        }
        val response = JSObject()
        response.put("held", pfd.statSize.coerceAtLeast(0))
        response.put("fd", pfd.detachFd())
        response.put("uri", target.toString())
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not save ${args.name}")
      }
    }
  }

  /**
   * Whether a received file named `name` ("Trip/a.jpg") is already in Downloads
   * or the picked folder, so the core can ask keep both or replace. Downloads
   * on Android 11+ only lists files this app saved; others read as absent.
   */
  @Command
  fun receivedExists(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute {
      try {
        val response = JSObject()
        response.put("exists", received(args) != null)
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not look for ${args.name}")
      }
    }
  }

  /**
   * The received file named `name`, opened for reading, so the core can tell
   * whether an arriving file is the same one: a descriptor, its URI and size.
   * `fd` is null when there is none, or it can't be read.
   */
  @Command
  fun readReceived(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute {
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
      invoke.resolve(response)
    }
  }

  /** Where the received file `args.name` ("Trip/a.jpg") is, in Downloads or the picked folder. */
  private fun received(args: CreateArgs): Uri? {
    val folders = args.name.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = args.name.substringAfterLast('/')
    return when {
      args.treeUri != null -> find(Uri.parse(args.treeUri), args.name)
      Build.VERSION.SDK_INT >= 29 -> downloadsEntry(name, folders)
      else -> File(legacyDownloads(folders), name).takeIf { it.exists() }?.let { Uri.fromFile(it) }
    }
  }

  /** Publishes a written file under its real name, or deletes an unfinished one. */
  @Command
  fun finishReceived(invoke: Invoke) {
    val args = invoke.parseArgs(FinishArgs::class.java)
    io.execute {
      try {
        val response = JSObject()
        response.put("uri", finish(args).toString())
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not save ${args.name}")
      }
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

  private fun create(args: CreateArgs): Uri {
    val resolver = app.contentResolver
    // "Trip/a.jpg": a file inside a sent folder.
    val folders = args.name.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = args.name.substringAfterLast('/')
    val extension = name.substringAfterLast('.', "").lowercase()
    val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
      ?: "application/octet-stream"
    return when {
      args.treeUri != null -> {
        val tree = Uri.parse(args.treeUri)
        val attempt = {
          val dir = folderAt(tree, folders, create = true) ?: error("could not create ${args.name}")
          DocumentsContract.createDocument(resolver, dir, "application/octet-stream", "$name.part")
            ?: error("could not create ${args.name}")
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
    } ?: error("could not create ${args.name}")
  }

  private fun finish(args: FinishArgs): Uri {
    val resolver = app.contentResolver
    val uri = Uri.parse(args.uri)
    val folders = args.name.split('/').dropLast(1).filter { it.isNotEmpty() }
    val name = args.name.substringAfterLast('/')
    // The core picked `name`: a file already there is one the user chose to replace.
    when {
      uri.scheme == "file" -> {
        val part = File(uri.path!!)
        if (!args.keep) {
          part.delete()
          return uri
        }
        val done = File(part.parentFile!!, name)
        // The file being replaced moves aside until ours has its name, so a
        // failed rename leaves it where it was.
        val aside = File(part.parentFile!!, asideName(name)).takeIf { done.exists() }
        if (aside != null) {
          aside.delete()
          if (!done.renameTo(aside)) error("could not replace ${args.name}")
        }
        if (!part.renameTo(done)) {
          aside?.renameTo(done)
          error("could not rename ${args.name}")
        }
        aside?.delete()
        return Uri.fromFile(done)
      }
      uri.authority == MediaStore.AUTHORITY -> {
        if (!args.keep) {
          resolver.delete(uri, null, null)
          return uri
        }
        // The entry being replaced moves aside until ours is published, so a
        // failed publish leaves it as it was. Another app's entry can't be
        // renamed: then ours keeps the name Android gives it.
        val aside = downloadsEntry(name, folders)?.takeIf { renameEntry(it, asideName(name)) }
        try {
          val published = resolver.update(uri, ContentValues().apply {
            put(MediaStore.Downloads.IS_PENDING, 0)
            put(MediaStore.Downloads.DISPLAY_NAME, name)
          }, null, null)
          if (published == 0) error("could not save ${args.name}")
        } catch (e: Exception) {
          aside?.let { renameEntry(it, name) }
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
        // The document being replaced moves aside until ours has its name, so
        // a failed rename leaves it as it was. A provider that can't rename it
        // gets the old behaviour: it goes first.
        val old = args.treeUri?.let { find(Uri.parse(it), args.name) }
        val aside = old?.let { runCatching { DocumentsContract.renameDocument(resolver, it, asideName(name)) }.getOrNull() }
        if (old != null && aside == null) DocumentsContract.deleteDocument(resolver, old)
        val done = try {
          DocumentsContract.renameDocument(resolver, uri, name) ?: uri
        } catch (e: Exception) {
          aside?.let { runCatching { DocumentsContract.renameDocument(resolver, it, name) } }
          throw e
        }
        aside?.let { runCatching { DocumentsContract.deleteDocument(resolver, it) } }
        return done
      }
    }
  }

  /** Where a file being replaced waits until its replacement is in place. */
  private fun asideName(name: String) = "$name.waft-replaced"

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
    )?.use { cursor ->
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
    app.contentResolver.query(children, columns, null, null, null)?.use { cursor ->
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

  /** `name`, or `name (2)`, `name (3)`…: a free name for an unfinished `.part` file. */
  private fun freeFile(dir: File, name: String): File {
    val stem = name.substringBeforeLast('.')
    val ext = name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
    var file = File(dir, name)
    var n = 2
    while (file.exists()) file = File(dir, "$stem ($n)$ext").also { n++ }
    return file
  }

  /** The name Settings shows (`device_name`, else the model) and whether this is a tablet. */
  @Command
  fun deviceInfo(invoke: Invoke) {
    val named = try {
      android.provider.Settings.Global.getString(app.contentResolver, "device_name")
    } catch (e: Exception) {
      null
    }
    val response = JSObject()
    response.put("name", if (named.isNullOrBlank()) Build.MODEL else named)
    response.put("tablet", activity.resources.configuration.smallestScreenWidthDp >= 600)
    invoke.resolve(response)
  }

  /** Whether the local network permission was granted when last checked. */
  private var localNetwork = false

  private fun granted(permission: String) =
    ContextCompat.checkSelfPermission(app, permission) == PackageManager.PERMISSION_GRANTED

  /**
   * Notifications, and the local network (Android 16+), which Waft needs to
   * reach devices on the same Wi-Fi: Nearby, LocalSend and direct LAN
   * transfers. Without it sends still work, through the relay. Each is
   * "granted", "ask" (the system dialog can still show) or "blocked" (only
   * Android's settings can turn it on). The setup sheet asks, not app launch.
   */
  private fun permissionStates() = JSObject().apply {
    put("notifications", notificationAccess())
    if (Build.VERSION.SDK_INT >= 36) put("localNetwork", access("localNetwork"))
    put("pushWake", Push.available(app))
  }

  private fun access(alias: String) = when (getPermissionState(alias)) {
    PermissionState.GRANTED -> "granted"
    PermissionState.PROMPT, PermissionState.PROMPT_WITH_RATIONALE -> "ask"
    else -> "blocked"
  }

  /** Also "blocked" when the permission is granted but notifications are off in settings. */
  private fun notificationAccess(): String {
    if (NotificationManagerCompat.from(app).areNotificationsEnabled()) return "granted"
    if (Build.VERSION.SDK_INT < 33) return "blocked"
    return access("notifications").let { if (it == "granted") "blocked" else it }
  }

  @Command
  fun permissions(invoke: Invoke) = invoke.resolve(permissionStates())

  /** Shows the system dialog, or Android's settings page once the dialog can't show. */
  @Command
  fun askPermission(invoke: Invoke) {
    val alias = invoke.parseArgs(PermissionArgs::class.java).permission
    val state = if (alias == "notifications") notificationAccess() else access(alias)
    when (state) {
      "ask" -> requestPermissionForAlias(alias, invoke, "permissionAnswered")
      "blocked" -> {
        openPermissionSettings(alias)
        invoke.resolve(permissionStates())
      }
      else -> invoke.resolve(permissionStates())
    }
  }

  @PermissionCallback
  private fun permissionAnswered(invoke: Invoke) = invoke.resolve(permissionStates())

  private fun openPermissionSettings(alias: String) {
    val intent = if (alias == "notifications" && Build.VERSION.SDK_INT >= 26) {
      Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, app.packageName)
    } else {
      // The local network has no page of its own: the app's page lists its permissions.
      Intent(
        android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
        Uri.fromParts("package", app.packageName, null),
      )
    }
    activity.startActivity(intent)
  }

  /** The offline network this phone hosts, while it runs. */
  private var hotspot: WifiManager.LocalOnlyHotspotReservation? = null

  private val hotspotAlias get() = if (Build.VERSION.SDK_INT >= 33) "nearbyWifi" else "location"

  /**
   * Hosts a Wi-Fi network without internet (Android 8+), for two devices that
   * share no network: the other one joins it from a QR code, and Nearby and
   * direct transfers run over it. Resolves its name, password and security.
   */
  @Command
  fun startHotspot(invoke: Invoke) {
    if (Build.VERSION.SDK_INT < 26) return invoke.reject("This needs Android 8 or later.")
    hotspot?.let { return invoke.resolve(hotspotInfo(it)) }
    when (access(hotspotAlias)) {
      "granted" -> openHotspot(invoke)
      "ask" -> requestPermissionForAlias(hotspotAlias, invoke, "hotspotAnswered")
      else -> {
        openPermissionSettings(hotspotAlias)
        invoke.reject(HOTSPOT_PERMISSION)
      }
    }
  }

  @PermissionCallback
  private fun hotspotAnswered(invoke: Invoke) {
    if (access(hotspotAlias) == "granted") openHotspot(invoke) else invoke.reject(HOTSPOT_PERMISSION)
  }

  private fun openHotspot(invoke: Invoke) {
    val wifi = app.getSystemService(WifiManager::class.java)
    try {
      wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
        override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
          hotspot = reservation
          // Not the default network, so no callback fires: rebind iroh to the new interface.
          networkChanged()
          invoke.resolve(hotspotInfo(reservation))
        }

        // Android or the user stopped it: the offline network sheet stops showing its QR code.
        override fun onStopped() {
          hotspot = null
          networkChanged()
          nativeHotspotStopped()
        }

        override fun onFailed(reason: Int) = invoke.reject(
          if (reason == ERROR_INCOMPATIBLE_MODE) "Turn off this phone's hotspot or tethering, then try again."
          else "Android couldn't start the network (error $reason)."
        )
      }, handler)
    } catch (e: Exception) {
      // Android 8 to 12 also want Location turned on.
      invoke.reject(e.message ?: "Android couldn't start the network.")
    }
  }

  @Suppress("DEPRECATION")
  private fun hotspotInfo(reservation: WifiManager.LocalOnlyHotspotReservation) = JSObject().apply {
    if (Build.VERSION.SDK_INT >= 30) {
      val config = reservation.softApConfiguration
      put("ssid", config.ssid)
      put("password", config.passphrase)
      // SoftApConfiguration.SECURITY_TYPE_WPA3_SAE: WPA3 only.
      put("wpa3Only", config.securityType == 3)
    } else {
      val config = reservation.wifiConfiguration
      put("ssid", config?.SSID?.removeSurrounding("\""))
      put("password", config?.preSharedKey?.removeSurrounding("\""))
      put("wpa3Only", false)
    }
  }

  @Command
  fun stopHotspot(invoke: Invoke) {
    hotspot?.close()
    hotspot = null
    networkChanged()
    invoke.resolve()
  }

  /** The app's theme setting: "light", "dark" or "system". */
  private var theme = "system"

  /** Dark icons on a light app, light ones on a dark app, in the system bars. */
  @Command
  fun setTheme(invoke: Invoke) {
    theme = invoke.parseArgs(ThemeArgs::class.java).theme
    applyTheme()
    invoke.resolve()
  }

  private fun applyTheme() {
    val dark = when (theme) {
      "dark" -> true
      "light" -> false
      else -> (activity.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
        Configuration.UI_MODE_NIGHT_YES
    }
    handler.post {
      if (activity.isDestroyed) return@post
      WindowCompat.getInsetsController(activity.window, activity.window.decorView).apply {
        isAppearanceLightStatusBars = !dark
        isAppearanceLightNavigationBars = !dark
      }
    }
  }

  /** This phone's push ID (ADR 0016), or null without Google Play Services. */
  @Command
  fun pushId(invoke: Invoke) {
    invoke.resolve(JSObject().put("id", Push.id(app) ?: JSONObject.NULL))
  }

  /** Wake by push turned on or off: registers or unregisters the push ID. */
  @Command
  fun setPush(invoke: Invoke) {
    Push.setEnabled(app, invoke.parseArgs(PushArgs::class.java).enabled)
    invoke.resolve()
  }

  @Command
  fun setBackgroundService(invoke: Invoke) {
    val args = invoke.parseArgs(ActiveArgs::class.java)
    PresenceService.remember(app, args.steady)
    try {
      PresenceService.set(app, args.active, args.transfer)
      invoke.resolve()
    } catch (e: Exception) {
      // Android 12+ refuses to start one from the background: the shell asks again on resume.
      invoke.reject(e.message ?: "background service refused")
    }
  }

  @Command
  fun setTransferProgress(invoke: Invoke) {
    val args = invoke.parseArgs(ProgressArgs::class.java)
    // On the main thread, like the service's own start, so the two can't interleave.
    handler.post { PresenceService.showProgress(app, args.title, args.body, args.done, args.total) }
    invoke.resolve()
  }

  override fun onPause(activity: AppCompatActivity) {
    super.onPause(activity)
    nativeForeground(false)
    holdMulticast(false)
  }

  /** The system's dark mode flipped while the app was open. */
  override fun onConfigurationChanged(newConfig: Configuration) = applyTheme()

  override fun onResume(activity: AppCompatActivity) {
    super.onResume(activity)
    nativeForeground(true)
    holdMulticast(true)
    Push.sync(app)
    // Just allowed (the dialog pauses the app): reach the LAN and Nearby now.
    if (!localNetwork && granted(LOCAL_NETWORK)) {
      localNetwork = true
      networkChanged()
    }
    // The system theme may have flipped while away ("system" follows it).
    applyTheme()
  }

  companion object {
    /** Android 16+'s runtime permission for the local network. */
    const val LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"

    const val HOTSPOT_PERMISSION = "Allow Waft to find nearby devices, then try again."

    const val UNREADABLE = "Waft can't read those files. Try sharing them again."

    /** A picked folder past these is refused rather than read into memory. */
    const val TREE_MAX_DEPTH = 64
    const val TREE_MAX_ENTRIES = 50_000
    const val TREE_TOO_BIG = "That folder is too big or too deep to send. Pick a smaller one."

    const val FOLDER_CACHE_MAX = 512
    const val FOLDER_CACHE_MS = 60_000L

    /**
     * File work off the main thread, a few at a time: a big folder receive
     * asks for thousands of files, and a thread each would exhaust memory.
     * Shared by every plugin instance; the process outlives each Activity.
     */
    val io: java.util.concurrent.ExecutorService = java.util.concurrent.Executors.newFixedThreadPool(4)
  }
}

/**
 * Network changes for the life of the process, not of the Activity: the core
 * outlives the Activity once Waft is swiped from Recents, and still needs to
 * hear of Wi-Fi and mobile data switches (#489). Registered once with the
 * application context; reports through the newest plugin instance, whose
 * native calls don't depend on its Activity.
 */
internal object NetworkWatch {
  private val handler = Handler(Looper.getMainLooper())
  @Volatile private var plugin: WaftPlugin? = null
  private var registered = false
  private val notify = Runnable { plugin?.notifyNetworkNow() }

  @Synchronized
  fun start(latest: WaftPlugin, context: android.content.Context) {
    plugin = latest
    if (registered) return
    val callback = object : ConnectivityManager.NetworkCallback() {
      override fun onAvailable(network: Network) = changed()
      override fun onLost(network: Network) = changed()
      override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = changed()
    }
    context.getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(callback)
    registered = true
  }

  /** A Wi-Fi hand-over fires several callbacks; report once, 500 ms after the last. */
  fun changed() {
    handler.removeCallbacks(notify)
    handler.postDelayed(notify, 500)
  }
}
