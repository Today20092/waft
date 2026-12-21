package app.usewaft.android

import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.app.NotificationManagerCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  private external fun nativeBackgrounded(stopped: Boolean)

  override fun onStart() {
    super.onStart()
    PhoneNotifications.visible = true
    nativeBackgrounded(false)
  }

  override fun onStop() {
    if (!isChangingConfigurations) {
      PhoneNotifications.visible = false
      nativeBackgrounded(true)
    }
    super.onStop()
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    if (!WakeService.coreRunning) PhoneNotifications.clearOldQuestions(this)
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Edge to edge, Android no longer shrinks the window for the keyboard. Lift
    // the page above it, less the bars the page already keeps clear of (CSS
    // safe-area insets), so bottom buttons stay in reach while typing.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars()).bottom
      view.setPadding(0, 0, 0, (keyboard - bars).coerceAtLeast(0))
      insets
    }
  }

  override fun onResume() {
    // Before the plugin's resume asks the service again: Android has reset the
    // dataSync budget, so a transfer dropped by onTimeout gets it back.
    PresenceService.foregrounded()
    super.onResume()
    // Waft is open, so a waiting send shows here with its own notification.
    // The plain "Something is waiting for you" goes, also when the send
    // behind it was cancelled meanwhile.
    NotificationManagerCompat.from(this).apply {
      cancel(WakeService.NOTIFICATION_ID)
      cancel(UpdatedReceiver.NOTIFICATION_ID)
    }
  }
}
