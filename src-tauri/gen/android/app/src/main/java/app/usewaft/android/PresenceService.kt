package app.usewaft.android

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicInteger

/**
 * Keeps Waft reachable while it is in the background: Contacts can find it and
 * send to it, and Nearby (mDNS) keeps working. Started and stopped by the Rust
 * shell through `WaftPlugin.setBackgroundService`.
 *
 * While a Transfer runs it also holds a partial wake lock and a high-perf
 * Wi-Fi lock, so the transfer keeps going with the screen off, and adds the
 * `dataSync` type (Android 15 caps it at 6 h a day; see [onTimeout]), and its
 * notification shows the transfer's progress instead (see [showProgress]).
 */
class PresenceService : Service() {
  private var multicastLock: WifiManager.MulticastLock? = null
  private var wakeLock: PowerManager.WakeLock? = null
  private var wifiLock: WifiManager.WifiLock? = null
  private var presence = false
  private lateinit var notification: android.app.Notification

  override fun onBind(intent: Intent?): IBinder? = null

  /**
   * Implemented in Rust: the service runs without `dataSync` though the core
   * asked for it, so the shell asks again once Waft is back on screen.
   */
  private external fun nativeTransferDropped()
  private external fun nativePromotionRefused()

  /** Tells the shell, when its library is loaded in this process (it always is once the core runs). */
  private fun transferDropped() {
    if (WakeService.coreRunning) nativeTransferDropped()
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (Build.VERSION.SDK_INT >= 26) {
      getSystemService(NotificationManager::class.java).createNotificationChannels(
        listOf(
          NotificationChannel(CHANNEL, "Ready to receive", NotificationManager.IMPORTANCE_MIN),
          // Low, not min: it shows in the status bar (and can be a Live Update) without a sound.
          NotificationChannel(TRANSFER_CHANNEL, "Transfers in progress", NotificationManager.IMPORTANCE_LOW),
        ),
      )
    }
    presence = intent?.getBooleanExtra(EXTRA_PRESENCE, false) ?: false
    val asked = intent?.getBooleanExtra(EXTRA_TRANSFER, false) ?: false
    // Android 15+ ended the dataSync budget ([onTimeout]): asking again would crash.
    val transfer = asked && !dataSyncSpent
    if (asked && !transfer) transferDropped()
    transferring = transfer
    if (!transfer) progress = null
    notification = if (transfer) progressNotification(this) else readyNotification()
    if (!presence && !transfer) {
      // A stop sent while a start was pending (a send that fails at once): Android still
      // expects startForeground from that start, so make the call, then stop.
      val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE else 0
      try {
        ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)
        PhoneNotifications.serviceStarted()
      } catch (refused: IllegalStateException) {
        // Past the background exemption: it stops just below either way.
      }
    }
    if (starting.decrementAndGet() < 0) starting.set(0)
    if (!startAs(presence, transfer)) return START_NOT_STICKY
    // startAs may have dropped dataSync, so read what it left.
    if (transferring) holdTransferLocks() else releaseTransferLocks()

    // Android drops multicast packets without this lock, which silences mDNS
    // and LocalSend discovery in the background (`WaftPlugin` holds its own on screen).
    if (multicastLock == null) {
      multicastLock = getSystemService(WifiManager::class.java)
        ?.createMulticastLock("waft-nearby")
        ?.apply {
          setReferenceCounted(false)
          acquire()
        }
    }
    // Not sticky: a restart without the app process would have no core to keep alive.
    return START_NOT_STICKY
  }

  /** Android 15+: the daily `dataSync` budget ran out. Drop it within seconds or the app crashes. */
  override fun onTimeout(startId: Int, fgsType: Int) {
    dropDataSync()
    startAs(presence, false)
  }

  /** Runs on without `dataSync` until Waft is next on screen, when Android resets the budget. */
  private fun dropDataSync() {
    dataSyncSpent = true
    releaseTransferLocks()
    transferring = false
    notification = readyNotification()
    transferDropped()
  }

  private fun readyNotification() = NotificationCompat.Builder(this, CHANNEL)
    .setSmallIcon(R.drawable.ic_stat_waft)
    .setContentTitle("Waft is ready to receive")
    .setContentText("Your devices and contacts can send to this phone.")
    .setContentIntent(openApp(this))
    .setOngoing(true)
    .setPriority(NotificationCompat.PRIORITY_MIN)
    .build()

  /** Returns false (and stops) when there is nothing to run for. */
  private fun startAs(presence: Boolean, transfer: Boolean): Boolean {
    if (!presence && !transfer) {
      stopSelf()
      return false
    }
    var type = 0
    if (Build.VERSION.SDK_INT >= 29) {
      if (presence) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
      if (transfer) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
    }
    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)
      PhoneNotifications.serviceStarted()
    } catch (e: IllegalStateException) {
      // Android 15+ refuses dataSync once its budget is spent (also from a past process
      // run, which dataSyncSpent can't know): drop it rather than crash.
      if (!transfer) {
        // The exemption may expire between startForegroundService and
        // promotion. A later resume must retry even steady presence.
        stopSelf()
        if (WakeService.coreRunning) nativePromotionRefused()
        if (WakeWindow.refused()) WakeService.waiting(this)
        return false
      }
      if (Build.VERSION.SDK_INT < 31 || e !is android.app.ForegroundServiceStartNotAllowedException) throw e
      dropDataSync()
      if (!presence) {
        // About to stop, but Android still expects startForeground from this start (see onStartCommand).
        val connected = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE else 0
        try {
          ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, connected)
          PhoneNotifications.serviceStarted()
        } catch (refused: IllegalStateException) {
          // The background exemption ran out too: nothing can run, so stop instead of crashing.
          stopSelf()
          return false
        }
      }
      return startAs(presence, false)
    }
    return true
  }

  private fun holdTransferLocks() {
    val lock = wakeLock ?: getSystemService(PowerManager::class.java)
      ?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "waft:transfer")
      ?.apply { setReferenceCounted(false) }
      ?.also { wakeLock = it }
    // Taken again once its timeout lapsed, or later transfers would run without it.
    if (lock?.isHeld == false) lock.acquire(LOCK_TIMEOUT_MS) // Timeout: safety net if a transfer's end is never reported.

    if (wifiLock == null) {
      @Suppress("DEPRECATION") // HIGH_PERF still works; LOW_LATENCY is for screen-on use.
      val mode = WifiManager.WIFI_MODE_FULL_HIGH_PERF
      wifiLock = getSystemService(WifiManager::class.java)
        ?.createWifiLock(mode, "waft:transfer")
        ?.apply {
          setReferenceCounted(false)
          acquire()
        }
    }
  }

  private fun releaseTransferLocks() {
    wakeLock?.takeIf { it.isHeld }?.release()
    wakeLock = null
    wifiLock?.takeIf { it.isHeld }?.release()
    wifiLock = null
  }

  override fun onDestroy() {
    PhoneNotifications.serviceStopped()
    transferring = false
    progress = null
    releaseTransferLocks()
    multicastLock?.takeIf { it.isHeld }?.release()
    multicastLock = null
    super.onDestroy()
  }

  companion object {
    const val CHANNEL = "presence"
    const val TRANSFER_CHANNEL = "transfer"
    const val NOTIFICATION_ID = 1
    const val EXTRA_PRESENCE = "presence"
    const val EXTRA_TRANSFER = "transfer"
    const val LOCK_TIMEOUT_MS = 6 * 60 * 60 * 1000L

    /** `startForegroundService` calls whose `onStartCommand` hasn't run yet. */
    private val starting = AtomicInteger()

    /** Android 15+ spent the `dataSync` budget; cleared when Waft comes on screen ([foregrounded]). */
    @Volatile private var dataSyncSpent = false

    /** Waft is on screen: Android resets the `dataSync` budget, so transfers may ask for it again. */
    fun foregrounded() {
      dataSyncSpent = false
    }

    /**
     * The only way to start or stop this service (`scripts/check-android-services.mjs`).
     * Stopping it while a start is pending makes Android kill the app
     * (ForegroundServiceDidNotStartInTimeException), so that stop goes to the service as
     * an intent and it stops itself. Throws when Android refuses a start from the background.
     * Synchronized, so a stop can't read [starting] between another call's check and its start.
     */
    @Synchronized
    fun set(context: Context, presence: Boolean, transfer: Boolean) {
      val intent = Intent(context, PresenceService::class.java)
        .putExtra(EXTRA_PRESENCE, presence)
        .putExtra(EXTRA_TRANSFER, transfer)
      if (!presence && !transfer && starting.get() == 0) {
        context.stopService(intent)
        return
      }
      starting.incrementAndGet()
      try {
        ContextCompat.startForegroundService(context, intent)
      } catch (e: Exception) {
        starting.decrementAndGet()
        throw e
      }
    }

    private class Progress(val title: String, val body: String, val done: Long, val total: Long)

    // Read and written on the main thread only: the service's callbacks and [showProgress].
    private var transferring = false
    private var progress: Progress? = null

    /**
     * The core's latest word on its running transfers. Kept for the service's
     * next start too, since the first one can arrive before the service runs.
     */
    fun showProgress(context: Context, args: ProgressArgs) {
      progress = Progress(args.title, args.body, args.done, args.total)
      refreshProgress(context, args.redact)
    }

    fun hideProgressDetails(context: Context) {
      progress = null
      refreshProgress(context, redact = true)
    }

    private fun refreshProgress(context: Context, redact: Boolean) {
      if (!transferring) return
      PhoneNotifications.progress(redact) {
        if (transferring) context.getSystemService(NotificationManager::class.java)
          .notify(NOTIFICATION_ID, progressNotification(context))
      }
    }

    private fun progressNotification(context: Context): android.app.Notification {
      val now = progress
      val builder = NotificationCompat.Builder(context, TRANSFER_CHANNEL)
        .setSmallIcon(R.drawable.ic_stat_waft)
        .setContentTitle(now?.title ?: "Transfer in progress")
        .setContentIntent(openAt(context, "waft://history#running"))
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .setCategory(NotificationCompat.CATEGORY_PROGRESS)
        .setPriority(NotificationCompat.PRIORITY_LOW)
      if (now != null && now.total > 0) {
        builder
          .setContentText(now.body)
          .setProgress(PROGRESS_MAX, (now.done * PROGRESS_MAX / now.total).toInt().coerceIn(0, PROGRESS_MAX), false)
      } else {
        builder.setProgress(0, 0, true)
      }
      // Android 16: a Live Update, kept at the top of the shade and as a status bar chip.
      if (Build.VERSION.SDK_INT >= 36) {
        builder.addExtras(Bundle().apply { putBoolean(android.app.Notification.EXTRA_REQUEST_PROMOTED_ONGOING, true) })
      }
      return builder.build()
    }

    private const val PROGRESS_MAX = 1000

    /** Opens Waft where `link` says. */
    fun openAt(context: Context, link: String): PendingIntent = PendingIntent.getActivity(
      context,
      NOTIFICATION_ID,
      Intent(context, MainActivity::class.java).setAction(Intent.ACTION_VIEW)
        .setData(android.net.Uri.parse(link)),
      PendingIntent.FLAG_IMMUTABLE,
    )

    /** Opens Waft where it was. */
    fun openApp(context: Context): PendingIntent = PendingIntent.getActivity(
      context,
      0,
      context.packageManager.getLaunchIntentForPackage(context.packageName)
        ?: Intent(context, MainActivity::class.java),
      PendingIntent.FLAG_IMMUTABLE,
    )

    private fun prefs(context: Context) = context.getSharedPreferences("presence", Context.MODE_PRIVATE)

    /** Remembers the core's steady presence (not a push wake's window), so [UpdatedReceiver] knows after an update. */
    fun remember(context: Context, wanted: Boolean) = prefs(context).edit().putBoolean("wanted", wanted).apply()

    fun wanted(context: Context) = prefs(context).getBoolean("wanted", false)
  }
}
