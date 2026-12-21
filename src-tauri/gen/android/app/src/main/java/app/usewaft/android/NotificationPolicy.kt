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
) = push && alerts && permission && !visible

/** One timer for the package. A completed transfer goes before progress
 * and questions. Replacing a tag keeps its place among its peers.
 * The owner serializes submissions, cancellations and timer callbacks. */
class PostingQueue<T>(
  private val later: (() -> Unit) -> Unit,
  private val post: (T) -> Unit,
) {
  private class Job<T>(val value: T, val terminal: Boolean)
  private val pending = linkedMapOf<String, Job<T>>()
  private var tick: Any? = null

  fun update(tag: String, value: T, terminal: Boolean = true) {
    pending[tag] = Job(value, terminal)
    if (tick == null) drain()
  }

  // An old title is visible until replaced. Remove even a queued copy of
  // it, replace it now and count this post against the next ordinary slot.
  fun redact(tag: String, value: T) {
    pending.remove(tag)
    postedNow()
    post(value)
  }

  private fun drain() {
    val next = pending.entries.firstOrNull { it.value.terminal }
      ?: pending.entries.firstOrNull() ?: return
    pending.remove(next.key)
    postedNow()
    post(next.value.value)
  }

  // Mandatory startForeground calls cannot wait for the next slot.
  // Count them against the same budget before sending another update.
  fun postedNow() {
    val ticket = Any()
    tick = ticket
    later {
      if (tick === ticket) {
        tick = null
        drain()
      }
    }
  }

  fun remove(tag: String) { pending.remove(tag) }
  fun clearExcept(keep: Set<String>) { pending.keys.retainAll(keep) }
}

/** Android can accept a post before listing it in activeNotifications.
 * Record its revision at submission. A tap never removes pending work. */
class SubmittedTags {
  private val revisions = mutableMapOf<String, String>()

  fun record(tag: String, revision: String) { revisions[tag] = revision }
  fun forget(tag: String) { revisions.remove(tag) }

  fun consume(tag: String, revision: String, restored: () -> String?): Boolean {
    if ((revisions[tag] ?: restored()) != revision) return false
    forget(tag)
    return true
  }

  fun clear(visible: Set<String>): Set<String> {
    val tags = visible + revisions.keys
    revisions.clear()
    return tags
  }
}

/** Only a refused push window warrants a fallback. A presence start
 * on its own, or after that window ended, should stay quiet. */
class PushWindow {
  private var until = 0L

  fun hold(now: Long, duration: Long) { until = now + duration }
  fun end() { until = 0L }
  fun active(now: Long) = now < until
}
