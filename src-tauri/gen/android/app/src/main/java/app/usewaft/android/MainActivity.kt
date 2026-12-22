package app.usewaft.android

import android.content.Intent
import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  private external fun nativeBackgrounded(stopped: Boolean)

  override fun onStart() {
    super.onStart()
    PhoneNotifications.inView(this, true)
    nativeBackgrounded(false)
  }

  override fun onStop() {
    if (!isChangingConfigurations) {
      PhoneNotifications.inView(this, false)
      nativeBackgrounded(true)
    }
    super.onStop()
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    if (!WakeService.coreRunning) PhoneNotifications.clearOldQuestions(this)
    // Reopened from Recents, or after Android stopped the process: this intent
    // was handled then. Again, it would send a favourite the same files twice.
    val reopened = (intent?.flags ?: 0) and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    if (savedInstanceState != null || reopened) intent = Intent(this, MainActivity::class.java)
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

  override fun onNewIntent(intent: Intent) {
    // For a share that arrives before the plugin loads, which reads this one then.
    setIntent(intent)
    super.onNewIntent(intent)
  }

  override fun onResume() {
    // Before the plugin's resume asks the service again: Android has reset the
    // dataSync budget, so a transfer dropped by onTimeout gets it back.
    PresenceService.foregrounded()
    super.onResume()
    PhoneNotifications.cancelUpdate(this)
  }
}
