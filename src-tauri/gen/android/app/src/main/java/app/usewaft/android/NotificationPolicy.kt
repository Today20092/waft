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
fun showWaiting(
  push: Boolean,
  alerts: Boolean,
  permission: Boolean,
  visible: Boolean,
  specific: Boolean = false,
) = push && alerts && permission && !visible && !specific

/** Post the first result now, then the latest at each tick until idle.
 * The owner serializes ticks, updates and cancellations. A timer from
 * before a cancellation cannot publish a replacement under the same tag. */
class ResultUpdates<T : Any>(
  private val later: (() -> Unit) -> Unit,
  private val post: (T) -> Unit,
) {
  private class Slot<T>(var latest: T? = null)
  private val slots = mutableMapOf<String, Slot<T>>()

  fun update(tag: String, value: T) {
    val current = slots[tag]
    if (current != null) {
      current.latest = value
      return
    }
    val slot = Slot<T>()
    slots[tag] = slot
    later {
      if (slots[tag] === slot) {
        slots.remove(tag)
        slot.latest?.let { update(tag, it) }
      }
    }
    post(value)
  }

  fun remove(tag: String) {
    slots.remove(tag)
  }

  fun clear() = slots.clear()
}

/** Only a refused push window warrants a fallback. A presence start
 * on its own, or after that window ended, should stay quiet. */
class PushWindow {
  private var until = 0L

  fun hold(now: Long, duration: Long) { until = now + duration }
  fun end() { until = 0L }
  fun active(now: Long) = now < until
}
