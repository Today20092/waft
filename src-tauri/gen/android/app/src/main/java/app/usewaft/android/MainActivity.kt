package app.usewaft.android

import android.content.Intent
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.plugin.PluginManager

class MainActivity : TauriActivity() {
  private external fun nativeBackgrounded(stopped: Boolean)

  companion object {
    /** The Activity on screen last: an older one can stop after it started. */
    private var latest: java.lang.ref.WeakReference<MainActivity>? = null
  }

  private var page: WebView? = null

  // Tauri's own Back handler stays with the first Activity and its page, so one
  // opened later had none, and Back closed Waft. On only while there is a page to
  // go back to: otherwise Android animates leaving Waft.
  private val back = object : OnBackPressedCallback(false) {
    override fun handleOnBackPressed() {
      page?.goBack()
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    page = webView
  }

  override fun onWebViewHistoryChanged(webView: WebView) {
    super.onWebViewHistoryChanged(webView)
    back.isEnabled = webView.canGoBack()
  }

  override fun onDestroy() {
    super.onDestroy()
    // Tauri leaves the page running. The process lives on without this window,
    // so each one closed would keep its memory and still take shares.
    if (!isChangingConfigurations) page?.let {
      (it.parent as? ViewGroup)?.removeView(it)
      it.destroy()
    }
    page = null
  }

  override fun onStart() {
    super.onStart()
    latest = java.lang.ref.WeakReference(this)
    PhoneNotifications.inView(this, true)
    nativeBackgrounded(false)
  }

  override fun onStop() {
    if (!isChangingConfigurations && latest?.get() === this) {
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
    NetworkWatch.beforeSockets(applicationContext)
    super.onCreate(savedInstanceState)
    onBackPressedDispatcher.addCallback(this, back)
    // The plugin reads the first Activity's intent as it loads. It loads once
    // per process, so hand it the intent that opened a later one.
    if (WakeService.coreRunning) PluginManager.onNewIntent(this.intent)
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
