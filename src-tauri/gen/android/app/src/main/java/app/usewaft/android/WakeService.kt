package app.usewaft.android

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.os.Build
import android.util.Base64
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.SecureRandom
import kotlin.concurrent.thread

/**
 * Push wake-up (ADR 0016): this phone's push ID and key, and its registration
 * with api.usewaft.app. Contacts get only the push ID (through the core); the
 * FCM token goes only to the Worker.
 */
object Push {
  private const val PREFS = "waft_push"
  private const val API = "https://api.usewaft.app/push/"

  fun available(context: Context) =
    GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS

  private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

  private fun random(): String {
    val bytes = ByteArray(16).also { SecureRandom().nextBytes(it) }
    return Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)
  }

  /** The push ID and the key that proves it is ours, made once. */
  @Synchronized
  private fun ids(context: Context): Pair<String, String> {
    val prefs = prefs(context)
    val id = prefs.getString("id", null)
    val key = prefs.getString("key", null)
    if (id != null && key != null) return id to key
    val made = random() to random()
    prefs.edit().putString("id", made.first).putString("key", made.second).apply()
    return made
  }

  /** The push ID, or null where push can't wake this phone. */
  fun id(context: Context): String? = if (available(context)) ids(context).first else null

  fun enabled(context: Context) = prefs(context).getBoolean("enabled", false)

  /** Wake by push turned on (registers, refreshing the token each start) or off (unregisters). */
  fun setEnabled(context: Context, enabled: Boolean) {
    prefs(context).edit().putBoolean("enabled", enabled).apply()
    if (!available(context)) return
    val app = context.applicationContext
    val messaging = FirebaseMessaging.getInstance()
    if (enabled) {
      messaging.token.addOnSuccessListener { register(app, it) }
    } else {
      post(app, "unregister", JSONObject())
      messaging.deleteToken()
    }
  }

  fun register(context: Context, token: String) = post(context, "register", JSONObject().put("token", token))

  private fun post(context: Context, path: String, body: JSONObject) {
    val (id, key) = ids(context)
    body.put("id", id).put("key", key)
    thread(name = "waft-push") {
      try {
        val connection = URL(API + path).openConnection() as HttpURLConnection
        connection.requestMethod = "POST"
        connection.connectTimeout = 15_000
        connection.readTimeout = 15_000
        connection.doOutput = true
        connection.setRequestProperty("Content-Type", "application/json")
        connection.outputStream.use { it.write(body.toString().toByteArray()) }
        val status = connection.responseCode
        if (status !in 200..299) Log.w("waft", "push $path: $status")
        connection.disconnect()
      } catch (e: Exception) {
        // Tried again on the next start.
        Log.w("waft", "push $path: ${e.javaClass.simpleName}")
      }
    }
  }
}

/**
 * Receives push wakes: an empty message that means a Contact's Outbox is
 * waiting. With the core running, it redials Contacts and stays up a while
 * (the Rust shell), so the offer and its usual notification arrive. Without
 * it, Android lets no background app open its window, so one plain
 * notification asks to open Waft.
 */
class WakeService : FirebaseMessagingService() {
  private external fun nativeWake()

  override fun onNewToken(token: String) {
    if (Push.enabled(this)) Push.register(this, token)
  }

  override fun onMessageReceived(message: RemoteMessage) {
    if (message.data["wake"] == null) return
    if (coreRunning) nativeWake() else showWaiting()
  }

  private fun showWaiting() {
    if (Build.VERSION.SDK_INT >= 26) {
      val channel = NotificationChannel(CHANNEL, "Waiting for you", NotificationManager.IMPORTANCE_HIGH)
      getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }
    val open = PendingIntent.getActivity(
      this,
      0,
      packageManager.getLaunchIntentForPackage(packageName),
      PendingIntent.FLAG_IMMUTABLE,
    )
    val notification = NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle("Something is waiting for you")
      .setContentText("Open Waft to receive it.")
      .setContentIntent(open)
      .setAutoCancel(true)
      .setPriority(NotificationCompat.PRIORITY_HIGH)
      .build()
    try {
      NotificationManagerCompat.from(this).notify(NOTIFICATION_ID, notification)
    } catch (e: SecurityException) {
      // Notifications are off: the offer waits until Waft is opened.
    }
  }

  companion object {
    const val CHANNEL = "wake"
    const val NOTIFICATION_ID = 2

    /** Set once the Rust core runs in this process (the plugin has loaded). */
    @Volatile
    var coreRunning = false
  }
}
