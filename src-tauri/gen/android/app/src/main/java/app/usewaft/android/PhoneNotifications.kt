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
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import app.tauri.annotation.InvokeArg
import java.util.UUID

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
        // Consume exactly the result that supplied this PendingIntent.
        // The core handles question removal.
        if (intent.getBooleanExtra("result", false)) {
          PhoneNotifications.consume(
            this, intent.getStringExtra("tag"), intent.getStringExtra("revision"),
          )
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
  private const val REVISION = "waft.revision"
  private const val PROGRESS = "service.progress"
  private const val WAKE = "service.wake"
  private const val UPDATED = "service.updated"
  private val submitted = SubmittedTags()
  private val handler = Handler(Looper.getMainLooper())
  // Leave room for mandatory foreground-service starts.
  private val posts = PostingQueue<() -> Unit>(
    later = { tick -> handler.postDelayed({ synchronized(this) { tick() } }, 350L) },
    post = { send ->
      try {
        send()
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
    posts.remove(WAKE)
    NotificationManagerCompat.from(context).cancel(WakeService.NOTIFICATION_ID)
  }

  // A push has no sender or transfer ID. A previous specific alert
  // cannot establish that this reminder is redundant.
  @Synchronized
  fun waiting(context: Context, post: () -> Unit) {
    posts.update(WAKE, {
      if (showWaiting(Push.enabled(context), Push.notifications(context), allowed(context), visible)) post()
    }, terminal = false)
  }

  @Synchronized
  fun updated(post: () -> Unit) = posts.update(UPDATED, post, terminal = false)

  @Synchronized
  fun cancelUpdate(context: Context) {
    posts.remove(UPDATED)
    NotificationManagerCompat.from(context).cancel(UpdatedReceiver.NOTIFICATION_ID)
  }

  @Synchronized
  fun progress(redact: Boolean, post: () -> Unit) {
    if (redact) posts.redact(PROGRESS, post)
    else posts.update(PROGRESS, post, terminal = false)
  }

  @Synchronized
  fun serviceStarted() {
    posts.remove(PROGRESS)
    posts.postedNow()
  }

  @Synchronized
  fun serviceStopped() = posts.remove(PROGRESS)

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
  fun consume(context: Context, tag: String?, revision: String?) {
    if (tag == null || revision == null) return
    val manager = context.getSystemService(NotificationManager::class.java)
    val current = submitted.consume(tag, revision) {
      // After process death only Android knows which revision is showing.
      manager.activeNotifications.firstOrNull { it.id == ID && it.tag == tag }
        ?.notification?.extras?.getString(REVISION)
    }
    if (current) manager.cancel(tag, ID)
  }

  private fun tap(context: Context, note: Notice, revision: String, action: String): PendingIntent {
    // Extras alone do not distinguish PendingIntents. Include the full
    // question and transfer, even for two updates of the same alert.
    val key = Uri.Builder().scheme("waft-notice")
      .appendPath(note.tag).appendPath(revision).appendPath(action).build()
    val intent = Intent(context, NotificationTapActivity::class.java)
      .setData(key)
      .putExtra("tap", action)
      .putExtra("tag", note.tag)
      .putExtra("revision", revision)
      .putExtra("result", !note.question)
    return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
  }

  @Synchronized
  fun update(context: Context, note: Notice) {
    when {
      note.clear -> {
        posts.clearExcept(setOf(WAKE, UPDATED))
        // Clearing may have overtaken a queued, redacted progress update.
        if (Looper.myLooper() == handler.looper) PresenceService.hideProgressDetails(context)
        else handler.post { PresenceService.hideProgressDetails(context) }
        val manager = context.getSystemService(NotificationManager::class.java)
        val visible = manager.activeNotifications.filter { it.id == ID }.mapNotNull { it.tag }.toSet()
        for (tag in submitted.clear(visible)) manager.cancel(tag, ID)
      }
      note.remove -> {
        posts.remove(note.tag)
        submitted.forget(note.tag)
        context.getSystemService(NotificationManager::class.java).cancel(note.tag, ID)
      }
      else -> posts.update(note.tag, { post(context, note) }, terminal = !note.question)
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
    val revision = UUID.randomUUID().toString()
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
      .setOngoing(note.ongoing)
      .setContentIntent(tap(context, note, revision, note.tap))
      .addExtras(Bundle().apply {
        putBoolean(QUESTION, note.question)
        putString(REVISION, revision)
      })
    for (button in note.actions) {
      builder.addAction(0, button.title, tap(context, note, revision, button.id))
    }
    submitted.record(note.tag, revision)
    manager.notify(note.tag, ID, builder.build())
  }
}
