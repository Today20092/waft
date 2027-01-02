package app.usewaft.android

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import androidx.core.content.IntentCompat
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import java.io.File

/**
 * Installs an update APK that Rust has downloaded and checked against the
 * feed's hash (issue #523), through a PackageInstaller session. Android shows
 * its own confirm screen; on Android 12+, once Waft is the installer of
 * record (it installed its own update), it may skip it (#522).
 */
object SelfUpdate {
  /** The `installApk` call waiting for Android's answer. */
  private var waiting: Invoke? = null

  /** What `installApk` resolves with: see `install_outcome` in updater.rs. */
  fun answer(outcome: String, message: String? = null) = JSObject().apply {
    put("outcome", outcome)
    message?.let { put("message", it) }
  }

  /** Writes `apk` into a new install session and commits it. Call off the main thread. */
  fun install(context: Context, apk: File, invoke: Invoke) {
    try {
      val installer = context.packageManager.packageInstaller
      val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        // Android still asks the first time, while another app is the installer of record.
        params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
      }
      // A test feed that names the real Waft must fail, not update the real Waft.
      if (BuildConfig.WAFT_DEV) params.setAppPackageName(context.packageName)
      val id = installer.createSession(params)
      installer.openSession(id).use { session ->
        apk.inputStream().use { input ->
          session.openWrite("waft.apk", 0, apk.length()).use { output ->
            input.copyTo(output)
            session.fsync(output)
          }
        }
        // A confirm screen left unanswered: this "Try again" takes over its wait.
        synchronized(this) {
          waiting?.resolve(answer("superseded"))
          waiting = invoke
        }
        // UpdatedReceiver tells the user to reopen Waft once it is replaced.
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(STARTED, true).apply()
        // Mutable: the installer adds its status to this intent.
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or
          (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0)
        val result = Intent(context, InstallResultReceiver::class.java)
        session.commit(PendingIntent.getBroadcast(context, id, result, flags).intentSender)
      }
    } catch (e: Exception) {
      // Answer once: a commit that threw leaves nothing for the receiver to report.
      synchronized(this) { if (waiting === invoke) waiting = null }
      invoke.resolve(answer("failed", e.message))
    }
  }

  fun finish(outcome: String, message: String?) {
    val invoke = synchronized(this) { waiting.also { waiting = null } }
    invoke?.resolve(answer(outcome, message))
  }

  /** Whether an in-app update was started since the last replace, and forgets it. */
  fun takeStarted(context: Context): Boolean {
    val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    val started = prefs.getBoolean(STARTED, false)
    if (started) prefs.edit().remove(STARTED).apply()
    return started
  }

  private const val PREFS = "self-update"
  private const val STARTED = "started"
}

/** Android's answer to an install session: ask the user, or report how it ended. */
class InstallResultReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
      PackageInstaller.STATUS_PENDING_USER_ACTION -> {
        val confirm = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
        if (confirm == null) {
          SelfUpdate.finish("failed", null)
        } else {
          context.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
      }
      PackageInstaller.STATUS_SUCCESS -> SelfUpdate.finish("installed", null)
      PackageInstaller.STATUS_FAILURE_ABORTED -> SelfUpdate.finish("cancelled", null)
      else -> SelfUpdate.finish("failed", intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE))
    }
  }
}
