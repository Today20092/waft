package app.usewaft.android

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/**
 * After an APK update Android kills the app, and with it the Rust core that
 * Contacts reach. A foreground service started from here would show "ready to
 * receive" with no core behind it: the core starts only with the Activity
 * (the same limit as `WakeService`). So when presence was on, one plain
 * notification asks to open Waft. Android 12+ exempts this broadcast from
 * background-start limits and Android 15 restricts only BOOT_COMPLETED
 * receivers, so a connectedDevice start would be allowed; it would just have
 * nothing to serve. An update Waft installed itself gets it too: Android
 * doesn't reopen the app it replaced.
 */
class UpdatedReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    if (intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
    val selfUpdated = SelfUpdate.takeStarted(context)
    val wanted = PresenceService.wanted(context)
    if (!wanted && !selfUpdated) return
    if (Build.VERSION.SDK_INT >= 26) {
      val channel = NotificationChannel(CHANNEL, "Updates", NotificationManager.IMPORTANCE_DEFAULT)
      context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }
    val notification = NotificationCompat.Builder(context, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle("Waft was updated")
      .setContentText(
        if (wanted) "Open Waft so your devices and contacts can reach this phone again."
        else "Open Waft to use the new version."
      )
      .setContentIntent(PresenceService.openApp(context))
      .setAutoCancel(true)
      .build()
    try {
      NotificationManagerCompat.from(context).notify(NOTIFICATION_ID, notification)
    } catch (e: SecurityException) {
      // Notifications are off: Waft is reachable again once it is opened.
    }
  }

  companion object {
    const val CHANNEL = "updated"
    const val NOTIFICATION_ID = 3
  }
}
