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
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat

/**
 * Keeps Waft reachable while it is in the background: Contacts can find it and
 * send to it, and Nearby (mDNS) keeps working. Started and stopped by the Rust
 * shell through `WaftPlugin.setBackgroundService`.
 *
 * While a Transfer runs it also holds a partial wake lock and a high-perf
 * Wi-Fi lock, so the transfer keeps going with the screen off, and adds the
 * `dataSync` type (Android 15 caps it at 6 h a day; see [onTimeout]).
 */
class PresenceService : Service() {
  private var multicastLock: WifiManager.MulticastLock? = null
  private var wakeLock: PowerManager.WakeLock? = null
  private var wifiLock: WifiManager.WifiLock? = null
  private var presence = false
  private lateinit var notification: android.app.Notification

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (Build.VERSION.SDK_INT >= 26) {
      val channel = NotificationChannel(CHANNEL, "Ready to receive", NotificationManager.IMPORTANCE_MIN)
      getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }
    val open = PendingIntent.getActivity(
      this,
      0,
      packageManager.getLaunchIntentForPackage(packageName),
      PendingIntent.FLAG_IMMUTABLE,
    )
    notification = NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle("Waft is ready to receive")
      .setContentText("Your devices and contacts can send to this phone.")
      .setContentIntent(open)
      .setOngoing(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .build()
    presence = intent?.getBooleanExtra(EXTRA_PRESENCE, false) ?: false
    val transfer = intent?.getBooleanExtra(EXTRA_TRANSFER, false) ?: false
    if (!startAs(presence, transfer)) return START_NOT_STICKY
    if (transfer) holdTransferLocks() else releaseTransferLocks()

    // Android drops multicast packets without this lock, which silences mDNS
    // and LocalSend discovery (both run only while this service does).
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
    releaseTransferLocks()
    startAs(presence, false)
  }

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
    ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)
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
    releaseTransferLocks()
    multicastLock?.release()
    multicastLock = null
    super.onDestroy()
  }

  companion object {
    const val CHANNEL = "presence"
    const val NOTIFICATION_ID = 1
    const val EXTRA_PRESENCE = "presence"
    const val EXTRA_TRANSFER = "transfer"
    const val LOCK_TIMEOUT_MS = 6 * 60 * 60 * 1000L

    private fun prefs(context: Context) = context.getSharedPreferences("presence", Context.MODE_PRIVATE)

    /** Remembers what the core last asked for, so [UpdatedReceiver] knows after an update. */
    fun remember(context: Context, wanted: Boolean) = prefs(context).edit().putBoolean("wanted", wanted).apply()

    fun wanted(context: Context) = prefs(context).getBoolean("wanted", false)
  }
}
