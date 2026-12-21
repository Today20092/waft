package app.usewaft.android

/** A notification can launch the process before the native library loads.
 * The activity and plugin both call this on the main thread. */
class PendingTaps {
  private var deliver: ((String) -> Unit)? = null
  private val waiting = mutableListOf<String>()

  fun offer(action: String) {
    val send = deliver
    if (send == null) waiting.add(action) else send(action)
  }

  fun attach(send: (String) -> Unit) {
    deliver = send
    waiting.forEach(send)
    waiting.clear()
  }
}

/** The runtime dialog can never repair a muted channel or a system switch. */
fun notificationAccess(allowed: Boolean, runtime: String?): String = when {
  allowed -> "granted"
  runtime == "ask" -> "ask"
  else -> "blocked"
}

/** A delayed wake may outlive either switch, or the person may already
 * have opened the app by the time Android refuses the service. */
fun showWaiting(push: Boolean, alerts: Boolean, permission: Boolean, visible: Boolean) =
  push && alerts && permission && !visible
