package app.usewaft.android

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.Typeface
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import androidx.core.content.IntentCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import org.json.JSONArray
import org.json.JSONObject

// Direct Share shortcut ids and category (res/xml/shortcuts.xml).
private const val SHARE_PREFIX = "contact:"
private const val SHARE_CATEGORY = "app.usewaft.android.category.SHARE_TARGET"

/** What another app handed Waft. */
internal sealed interface Shared {
  /** A `waft://` or usewaft.app link it opened. */
  data class Link(val url: String) : Shared

  /**
   * The files, not read yet ([ShareTargets.describeAll]), else the text or link
   * it shared, the contact id when the share sheet's Direct Share picked one,
   * and how many files Waft refuses to read.
   */
  data class Items(val files: List<Uri>, val text: String?, val to: String?, val refused: Int) : Shared
}

/**
 * Shares in and out of Waft: reading what another app shares to it, the
 * files a picker returns, and my devices and favourites as Direct Share
 * targets in Android's share sheet.
 */
internal class ShareTargets(private val app: Context) {
  /** What `intent` shares, or null when it shares nothing. Marks it handled. */
  fun read(intent: Intent?): Shared? {
    val data = intent?.data
    val isLink = data?.scheme == "waft" || (data?.scheme == "https" && data.host == "usewaft.app")
    if (intent?.action == Intent.ACTION_VIEW && isLink) {
      val url = intent.data.toString()
      intent.action = null
      return Shared.Link(url)
    }
    val streams = when (intent?.action) {
      Intent.ACTION_SEND ->
        listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
      Intent.ACTION_SEND_MULTIPLE ->
        IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
          .orEmpty()
      else -> return null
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
    // Text or a link (Chrome's Share): the core sends it as a text file, as pasted text is (#142).
    val text = if (uris.isNotEmpty()) null else {
      intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        ?: clip?.let { c -> (0 until c.itemCount).firstNotNullOfOrNull { c.getItemAt(it).text?.toString() } }
    }?.takeIf { it.isNotBlank() }
    if (shared.isEmpty() && text == null) return null
    return Shared.Items(uris, text, to, shared.size - uris.size)
  }

  /**
   * Content URIs as the core's SendItem JSON, keeping read access to each so
   * a send waiting in the Outbox can still read it after a restart. A URI
   * whose provider refuses is left out.
   */
  fun describeAll(uris: List<Uri>): JSONArray {
    uris.forEach(::keepAccess)
    return JSONArray(uris.mapNotNull(::describe))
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
        // No row: the file is gone, or Waft got no access to it.
        if (!cursor.moveToFirst()) return null
        cursor.getString(0)?.let { name = it }
        if (!cursor.isNull(1)) size = cursor.getLong(1)
      }
    } catch (e: Exception) {
      android.util.Log.w("waft", "cannot read a shared file: ${e.javaClass.simpleName}")
      return null
    }
    val source = JSONObject().put("kind", "path").put("path", uri.toString())
    return JSONObject().put("name", name).put("size", size).put("source", source)
  }

  /** My devices and favourites as Direct Share targets, in order: Android lists them in its share sheet. */
  fun publish(targets: JSONArray) {
    val max = ShortcutManagerCompat.getMaxShortcutCountPerActivity(app)
    // Android throws on a blank label, and an exception here would drop everyone.
    val shortcuts = (0 until minOf(targets.length(), max)).map { i ->
      val t = targets.getJSONObject(i)
      val id = t.getString("id")
      val name = t.getString("name")
      ShortcutInfoCompat.Builder(app, SHARE_PREFIX + id)
        .setShortLabel(name.ifBlank { app.getString(R.string.app_name) })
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
  }

  /** Tells Android who was just sent to: its share sheet puts those used often first. */
  fun used(ids: List<String>) {
    val published = ShortcutManagerCompat.getDynamicShortcuts(app).map { it.id }
    ids.map { SHARE_PREFIX + it }.filter { it in published }
      .forEach { ShortcutManagerCompat.reportShortcutUsed(app, it) }
  }

  /**
   * The contact's photo, else their initial on a soft fill, as an adaptive icon:
   * 108 dp of art at 3 px each, of which Android shows the middle 72 dp as a
   * circle (or the phone maker's shape). The whole picture goes in that middle.
   */
  private fun shareIcon(name: String, photo: String): Bitmap {
    val size = 324
    val shown = 216
    val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val picture = photo.substringAfter("base64,", "").takeIf { it.isNotEmpty() }?.let {
      runCatching { Base64.decode(it, Base64.DEFAULT) }.getOrNull()
    }?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
    val fills = intArrayOf(0xFFFECDD3.toInt(), 0xFFFDE68A.toInt(), 0xFFA7F3D0.toInt(), 0xFFBAE6FD.toInt(), 0xFFDDD6FE.toInt(), 0xFFD9F99D.toInt())
    canvas.drawColor(fills[name.sumOf { it.code } % fills.size])
    if (picture != null) {
      val side = minOf(picture.width, picture.height)
      val left = (picture.width - side) / 2
      val top = (picture.height - side) / 2
      val crop = Rect(left, top, left + side, top + side)
      val paint = Paint(Paint.FILTER_BITMAP_FLAG)
      fun draw(width: Int) {
        val edge = (size - width) / 2
        canvas.drawBitmap(picture, crop, Rect(edge, edge, size - edge, size - edge), paint)
      }
      // An animal face has a clear background and ears near its corners: smaller, on the fill.
      if (picture.hasAlpha()) draw(shown * 4 / 5)
      else {
        // Stretched behind first: some launchers move the art and show past the middle.
        draw(size)
        draw(shown)
      }
      return bitmap
    }
    val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
      color = 0xFF1E1B4B.toInt()
      textSize = shown * 0.45f
      textAlign = Paint.Align.CENTER
      typeface = Typeface.DEFAULT_BOLD
    }
    // The first code point, so an emoji isn't cut in half.
    val trimmed = name.trim()
    val initial = if (trimmed.isEmpty()) "?" else trimmed.substring(0, trimmed.offsetByCodePoints(0, 1)).uppercase()
    canvas.drawText(initial, size / 2f, size / 2f - (text.ascent() + text.descent()) / 2, text)
    return bitmap
  }
}
