package app.usewaft.android

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat

/**
 * Keeps Waft reachable while it is in the background: Contacts can find it and
 * send to it, and Nearby (mDNS) keeps working. Started and stopped by the Rust
 * shell through `WaftPlugin.setBackgroundService`.
 */
class PresenceService : Service() {
  private var multicastLock: WifiManager.MulticastLock? = null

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
    val notification = NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle("Waft is ready to receive")
      .setContentText("Your devices and contacts can send to this phone.")
      .setContentIntent(open)
      .setOngoing(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .build()
    val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE else 0
    ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)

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

  override fun onDestroy() {
    multicastLock?.release()
    multicastLock = null
    super.onDestroy()
  }

  private companion object {
    const val CHANNEL = "presence"
    const val NOTIFICATION_ID = 1
  }
}
