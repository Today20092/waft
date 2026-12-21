package app.usewaft.android

import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import app.tauri.annotation.InvokeArg

@InvokeArg
class NoticeButton {
  lateinit var id: String
  lateinit var title: String
}

@InvokeArg
class Notice {
  lateinit var tag: String
  var clear = false
  var remove = false
  var question = false
  var ongoing = false
  lateinit var title: String
  lateinit var body: String
  lateinit var tap: String
  lateinit var actions: Array<NoticeButton>
}

/** Only Waft's immutable PendingIntents can deliver a decision. MainActivity
 * accepts links from other apps, so never read a decision from its extras. */
class NotificationTapActivity : Activity() {
  override fun onCreate(state: Bundle?) {
    super.onCreate(state)
    if (state == null) {
      val action = intent.getStringExtra("tap")
      if (!action.isNullOrEmpty()) {
        PhoneNotifications.taps.offer(action)
        // Android auto-cancels body taps only. A result button also
        // consumes its alert. Question removal belongs to the core.
        if (intent.getBooleanExtra("result", false)) {
          PhoneNotifications.dismiss(this, intent.getStringExtra("tag"))
        }
      }
      startActivity(Intent(this, MainActivity::class.java))
    }
    finish()
  }
}

object PhoneNotifications {
  private const val CHANNEL = "waft"
  // The tag identifies the transfer, pair request or device. Untagged
  // presence, wake and update notifications have their own IDs (1–3).
  private const val ID = 4
  private const val QUESTION = "waft.question"
  val taps = PendingTaps()
  private var visible = false
  private var specificUntil = 0L
  private val handler = Handler(Looper.getMainLooper())
  private val results = ResultUpdates<Pair<Context, Notice>>(
    later = { tick -> handler.postDelayed({ synchronized(this) { tick() } }, 1_000L) },
    post = { (context, note) ->
      try {
        post(context, note)
      } catch (_: SecurityException) {
        // Permission changed between the check and a delayed update.
      }
    },
  )

  @Synchronized
  fun inView(context: Context, shown: Boolean) {
    visible = shown
    if (shown) cancelWaiting(context)
  }

  @Synchronized
  fun cancelWaiting(context: Context) {
    NotificationManagerCompat.from(context).cancel(WakeService.NOTIFICATION_ID)
  }

  /** Push has no transfer ID. Prefer a specific alert during this wake
   * window, including one still in the shade after a process restart. */
  @Synchronized
  fun waiting(context: Context, post: () -> Unit) {
    val manager = context.getSystemService(NotificationManager::class.java)
    val specific = SystemClock.elapsedRealtime() < specificUntil || manager.activeNotifications.any {
      it.id == ID && (it.notification.extras.getBoolean(QUESTION) ||
        it.postTime >= System.currentTimeMillis() - WakeWindow.MS)
    }
    if (showWaiting(Push.enabled(context), Push.notifications(context), allowed(context), visible, specific)) {
      post()
    }
  }

  fun allowed(context: Context): Boolean {
    if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return false
    if (Build.VERSION.SDK_INT < 26) return true
    val manager = context.getSystemService(NotificationManager::class.java)
    return manager.getNotificationChannel(CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE
  }

  /** A dead process lost its questions. Keep results, which still open History. */
  fun clearOldQuestions(context: Context) {
    val manager = context.getSystemService(NotificationManager::class.java)
    for (shown in manager.activeNotifications) {
      if (shown.id == ID && shown.notification.extras.getBoolean(QUESTION)) {
        manager.cancel(shown.tag, ID)
      }
    }
  }

  @Synchronized
  fun dismiss(context: Context, tag: String?) {
    if (tag == null) return
    results.remove(tag)
    context.getSystemService(NotificationManager::class.java).cancel(tag, ID)
  }

  private fun tap(context: Context, note: Notice, action: String): PendingIntent {
    // Extras alone do not distinguish PendingIntents. Include the full
    // question and transfer, even for two updates of the same alert.
    val key = Uri.Builder().scheme("waft-notice").appendPath(note.tag).appendPath(action).build()
    val intent = Intent(context, NotificationTapActivity::class.java)
      .setData(key)
      .putExtra("tap", action)
      .putExtra("tag", note.tag)
      .putExtra("result", !note.question)
    return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
  }

  @Synchronized
  fun update(context: Context, note: Notice) {
    when {
      note.clear -> {
        results.clear()
        val manager = context.getSystemService(NotificationManager::class.java)
        for (shown in manager.activeNotifications) {
          if (shown.id == ID) manager.cancel(shown.tag, ID)
        }
      }
      note.remove -> dismiss(context, note.tag)
      note.question -> post(context, note)
      else -> results.update(note.tag, context.applicationContext to note)
    }
  }

  private fun post(context: Context, note: Notice) {
    if (!allowed(context)) return
    val manager = context.getSystemService(NotificationManager::class.java)
    if (Build.VERSION.SDK_INT >= 26) {
      val channel = NotificationChannel(CHANNEL, "Transfers and requests", NotificationManager.IMPORTANCE_HIGH)
      channel.enableVibration(true)
      manager.createNotificationChannel(channel)
    }
    // Build both versions before posting. Reading and reposting an active
    // notification later can resurrect a closed question or undo an update.
    val public = NotificationCompat.Builder(context, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle(note.title)
      .build()
    val builder = NotificationCompat.Builder(context, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_waft)
      .setContentTitle(note.title)
      .setContentText(note.body)
      .setStyle(NotificationCompat.BigTextStyle().bigText(note.body))
      .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
      .setPublicVersion(public)
      .setOnlyAlertOnce(true)
      .setPriority(NotificationCompat.PRIORITY_HIGH)
      .setAutoCancel(true)
      .setOngoing(note.ongoing)
      .setContentIntent(tap(context, note, note.tap))
      .addExtras(Bundle().apply { putBoolean(QUESTION, note.question) })
    for (button in note.actions) {
      builder.addAction(0, button.title, tap(context, note, button.id))
    }
    cancelWaiting(context)
    manager.notify(note.tag, ID, builder.build())
    specificUntil = SystemClock.elapsedRealtime() + WakeWindow.MS
  }
}
