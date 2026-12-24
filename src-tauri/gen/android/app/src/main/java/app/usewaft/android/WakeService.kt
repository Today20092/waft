package app.usewaft.android

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Base64
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.tasks.Tasks
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.SecureRandom
import java.util.concurrent.Executors

/**
 * Push wake-up (ADR 0016): this phone's push ID and key, and its registration
 * with api.usewaft.app. Contacts get only the push ID (through the core); the
 * FCM token goes only to the Worker.
 */
object Push {
  private const val PREFS = "waft_push"
  private const val API = "https://api.usewaft.app/push/"

  // Waft Dev has no Firebase registration, so never offers Wake by push.
  fun available(context: Context) = !BuildConfig.WAFT_DEV &&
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

  /** One at a time, so an off then on can't delete the token the on just registered. */
  private val worker = Executors.newSingleThreadExecutor()

  fun notifications(context: Context) = prefs(context).getBoolean("notifications", true)

  @Synchronized
  fun setEnabled(context: Context, enabled: Boolean, notifications: Boolean) {
    prefs(context).edit().putBoolean("notifications", notifications)
      .putBoolean("enabled", enabled).putBoolean("synced", false).apply()
    if (!enabled || !notifications) PhoneNotifications.cancelWaiting(context)
    sync(context)
  }

  /** A new FCM token: register it. */
  @Synchronized
  fun tokenChanged(context: Context) {
    prefs(context).edit().putBoolean("synced", false).apply()
    sync(context)
  }

  @Synchronized
  private fun markSynced(context: Context, enabled: Boolean) {
    // The switch moved meanwhile: the sync queued behind this one catches up.
    if (enabled(context) == enabled) prefs(context).edit().putBoolean("synced", true).apply()
  }

  /**
   * Brings api.usewaft.app in line with the switch. Until that lands it runs
   * again whenever Waft comes back on screen or the network changes.
   */
  fun sync(context: Context) {
    val app = context.applicationContext
    // Not before the shell first set the switch, or a fresh install would delete its token.
    if (!available(app) || !prefs(app).contains("enabled")) return
    worker.execute {
      if (prefs(app).getBoolean("synced", false)) return@execute
      val enabled = enabled(app)
      try {
        val messaging = FirebaseMessaging.getInstance()
        if (enabled) {
          post(app, "register", JSONObject().put("token", Tasks.await(messaging.token)))
        } else {
          post(app, "unregister", JSONObject())
          Tasks.await(messaging.deleteToken())
        }
        markSynced(app, enabled)
      } catch (e: Exception) {
        Log.w("waft", "push ${if (enabled) "register" else "unregister"}: ${e.javaClass.simpleName} ${e.message}")
      }
    }
  }

  /** Throws unless the Worker answers 2xx. */
  private fun post(context: Context, path: String, body: JSONObject) {
    val (id, key) = ids(context)
    body.put("id", id).put("key", key)
    val connection = URL(API + path).openConnection() as HttpURLConnection
    try {
      connection.requestMethod = "POST"
      connection.connectTimeout = 15_000
      connection.readTimeout = 15_000
      connection.doOutput = true
      connection.setRequestProperty("Content-Type", "application/json")
      connection.outputStream.use { it.write(body.toString().toByteArray()) }
      val status = connection.responseCode
      if (status !in 200..299) throw java.io.IOException("HTTP $status")
    } finally {
      connection.disconnect()
    }
  }
}

/**
 * Keeps the CPU and Wi-Fi up through a push wake's window, so Doze can't
 * suspend the phone before the core reconnects and the offer arrives. The
 * wake lock's timeout ends it on elapsed time even if nothing else runs.
 */
object WakeWindow {
  const val MS = 120_000L

  private val window = PushWindow()

  /** Promotion can fail after nativeWake returned success. Only a real
   * push window is eligible for the fallback, never steady presence. */
  @Synchronized
  fun refused(): Boolean {
    if (!window.active(SystemClock.elapsedRealtime())) return false
    end()
    return true
  }

  private var wakeLock: PowerManager.WakeLock? = null
  private var wifiLock: WifiManager.WifiLock? = null
  private val handler = Handler(Looper.getMainLooper())
  private val release = Runnable { synchronized(this) { wifiLock?.takeIf { it.isHeld }?.release() } }

  /** Ends the window at once: the core couldn't take the wake, so nothing will arrive. */
  @Synchronized
  fun end() {
    window.end()
    handler.removeCallbacks(release)
    wakeLock?.takeIf { it.isHeld }?.release()
    wifiLock?.takeIf { it.isHeld }?.release()
  }

  @Synchronized
  fun hold(context: Context) {
    window.hold(SystemClock.elapsedRealtime(), MS)
    val app = context.applicationContext
    val wake = wakeLock ?: app.getSystemService(PowerManager::class.java)
      ?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "waft:wake")
      ?.apply { setReferenceCounted(false) }
      ?.also { wakeLock = it }
    wake?.acquire(MS) // Again on each wake: restarts the timeout.
    @Suppress("DEPRECATION") // HIGH_PERF still works; LOW_LATENCY is for screen-on use.
    val mode = WifiManager.WIFI_MODE_FULL_HIGH_PERF
    val wifi = wifiLock ?: app.getSystemService(WifiManager::class.java)
      ?.createWifiLock(mode, "waft:wake")
      ?.apply { setReferenceCounted(false) }
      ?.also { wifiLock = it }
    if (wifi?.isHeld == false) wifi.acquire()
    // Runs while the wake lock keeps the CPU up, so on time.
    handler.removeCallbacks(release)
    handler.postDelayed(release, MS)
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
  /** True when the core took the wake (or its notifications are off), false to show [waiting]. */
  private external fun nativeWake(windowMs: Long): Boolean

  override fun onNewToken(token: String) = Push.tokenChanged(this)

  override fun onMessageReceived(message: RemoteMessage) {
    if (message.data["wake"] == null || !Push.enabled(this)) return
    if (!coreRunning) return waiting(this)
    WakeWindow.hold(this)
    // False also before the core has started, or when Android refused the background service:
    // then nothing will arrive in the window, so the locks go at once.
    if (!nativeWake(WakeWindow.MS)) {
      WakeWindow.end()
      waiting(this)
    }
  }

  companion object {
    fun waiting(service: Context) {
      val app = service.applicationContext
      PhoneNotifications.waiting(app) { postReminder(app) }
    }

    private fun postReminder(context: Context) {
      if (Build.VERSION.SDK_INT >= 26) {
        val channel = NotificationChannel(CHANNEL, "Waiting for you", NotificationManager.IMPORTANCE_HIGH)
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
      }
      val notification = NotificationCompat.Builder(context, CHANNEL)
        .setSmallIcon(R.drawable.ic_stat_waft)
        .setContentTitle("Something is waiting for you")
        .setContentText("Open Waft to receive it.")
        .setContentIntent(PresenceService.openAt(context, "waft://waiting"))
        .setOnlyAlertOnce(true)
        .setAutoCancel(true)
        .setPriority(NotificationCompat.PRIORITY_HIGH)
        .build()
      NotificationManagerCompat.from(context).notify(NOTIFICATION_ID, notification)
    }

    const val CHANNEL = "wake"
    const val NOTIFICATION_ID = 2

    /**
     * Set once the plugin loads, so the Rust library is in this process and [nativeWake] links.
     * Never cleared: the core outlives the Activity (swiped from Recents), and nativeWake says
     * false itself when it can't take the wake.
     */
    @Volatile
    var coreRunning = false
  }
}
