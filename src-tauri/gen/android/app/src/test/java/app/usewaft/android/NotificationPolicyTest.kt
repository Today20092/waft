package app.usewaft.android

import org.junit.Assert.*
import org.junit.Test

class NotificationPolicyTest {
  @Test fun aColdTapWaitsAndARecreatedWindowNeverReplaysIt() {
    val taps = PendingTaps()
    val seen = mutableListOf<String>()
    taps.offer("accept:q1:a")
    taps.offer("decline:q2:b")
    taps.attach { seen.add(it) }
    taps.attach { seen.add(it) }
    taps.offer("details:c")
    assertEquals(listOf("accept:q1:a", "decline:q2:b", "details:c"), seen)
  }

  @Test fun aChannelCanBeMutedEvenWithRuntimePermission() {
    assertEquals("blocked", notificationAccess(false, null))
    assertEquals("ask", notificationAccess(false, "ask"))
    assertEquals("blocked", notificationAccess(false, "blocked"))
    assertEquals("blocked", notificationAccess(false, "granted"))
    assertEquals("granted", notificationAccess(true, "granted"))
    assertEquals("granted", notificationAccess(true, null))
  }

  @Test fun aWaitingAlertRequiresBothSwitchesAndALockedOrBackgroundPhone() {
    assertTrue(showWaiting(true, true, true, false))
    assertFalse(showWaiting(false, true, true, false))
    assertFalse(showWaiting(true, false, true, false))
    assertFalse(showWaiting(true, true, false, false))
    assertFalse(showWaiting(true, true, true, true))
  }

  @Test fun privacyCancelsSubmittedTagsBeforeTheyAppearInTheShade() {
    val tags = SubmittedTags()
    tags.record("flight", "1")
    assertEquals(setOf("old", "flight"), tags.clear(setOf("old")))
    assertTrue(tags.clear(emptySet()).isEmpty())
  }

  @Test fun aTapOnTheFirstDoesNotConsumeTheTrailingUpdate() {
    val posted = mutableListOf<String>()
    val timers = ArrayDeque<() -> Unit>()
    val tags = SubmittedTags()
    val updates = PostingQueue<String>({ timers.add(it) }, {
      tags.record("a", it)
      posted.add(it)
    })
    updates.update("a", "first")
    updates.update("a", "second")
    assertTrue(tags.consume("a", "first") { null })
    timers.removeFirst()()
    assertEquals(listOf("first", "second"), posted)
    assertFalse(tags.consume("a", "first") { "first" })
    assertTrue(tags.consume("a", "second") { null })
    assertTrue(tags.consume("b", "restored") { "restored" })
    updates.update("a", "third")
    updates.remove("a")
    timers.removeFirst()()
    assertEquals(listOf("first", "second"), posted)
  }

  @Test fun onePackageBudgetGivesResultsPriorityAndKeepsEachLatestPost() {
    val posted = mutableListOf<Int>()
    val timers = ArrayDeque<() -> Unit>()
    val updates = PostingQueue<Int>({ timers.add(it) }, { posted.add(it) })
    updates.update("progress", 0, terminal = false)
    updates.update("question", 1, terminal = false)
    repeat(100) { updates.update("a", it) }
    updates.update("b", 100)
    updates.update("b", 101)
    updates.update("progress", 102, terminal = false)
    assertEquals(listOf(0), posted)
    for (expected in listOf(99, 101, 1, 102)) {
      assertEquals(1, timers.size)
      timers.removeFirst()()
      assertEquals(expected, posted.last())
    }
    updates.update("a", 103)
    updates.clearExcept(emptySet())
    timers.removeFirst()()
    assertEquals(listOf(0, 99, 101, 1, 102), posted)
  }

  @Test fun privacyReplacesNamedProgressBeforeSixteenResultsWithoutATick() {
    val posted = mutableListOf<String>()
    val timers = ArrayDeque<() -> Unit>()
    val posts = PostingQueue<String>({ timers.add(it) }, { posted.add(it) })
    posts.update("progress", "Sending to Sam", false)
    posts.clearExcept(setOf("wake", "update"))
    repeat(16) { posts.update("transfer:$it", "Redacted $it") }
    posts.redact("progress", "Transfer in progress")
    assertEquals("Transfer in progress", posted.last())
    while (timers.isNotEmpty()) timers.removeFirst()()
    assertEquals((0..15).map { "Redacted $it" }, posted.drop(2))
  }

  @Test fun aRestartNeedsTheCoreToReplayTheQueuedCorrection() {
    val timers = ArrayDeque<() -> Unit>()
    val tags = SubmittedTags()
    val posted = mutableListOf<String>()
    val posts = PostingQueue<String>({ timers.add(it) }, {
      tags.record("group", it)
      posted.add(it)
    })
    posts.update("group", "both unconfirmed")
    assertTrue(tags.consume("group", "both unconfirmed") { null })
    posted.clear()
    posts.update("group", "one unconfirmed")
    assertTrue(posted.isEmpty())
    assertEquals(1, timers.size)
    timers.clear() // Android killed the process before the next slot.
    val restarted = PostingQueue<String>({ timers.add(it) }, { posted.add(it) })
    restarted.update("group", "one unconfirmed")
    assertEquals(listOf("one unconfirmed"), posted)
  }

  @Test fun foregroundStartTakesTheNextSlotAndPrivacyKeepsReminders() {
    val posted = mutableListOf<String>()
    val timers = ArrayDeque<() -> Unit>()
    val updates = PostingQueue<String>({ timers.add(it) }, { posted.add(it) })
    updates.update("a", "first")
    updates.update("a", "private")
    updates.update("wake", "waiting", false)
    updates.postedNow()
    updates.clearExcept(setOf("wake"))
    timers.removeFirst()()
    assertEquals(listOf("first"), posted)
    timers.removeFirst()()
    assertEquals(listOf("first", "waiting"), posted)
  }

  @Test fun anEarlierAlertCannotSilenceAnUnrelatedPush() {
    val posted = mutableListOf<String>()
    val timers = ArrayDeque<() -> Unit>()
    val updates = PostingQueue<String>({ timers.add(it) }, { posted.add(it) })
    updates.update("sender-a", "result")
    if (showWaiting(true, true, true, false)) updates.update("wake", "sender-b", false)
    timers.removeFirst()()
    assertEquals(listOf("result", "sender-b"), posted)
    assertFalse(showWaiting(true, true, false, false))
  }

  @Test fun onlyAnActivePushNeedsAFallbackWhenPromotionFails() {
    val window = PushWindow()
    assertFalse(window.active(5))
    window.hold(5, 100)
    assertTrue(window.active(6))
    window.end()
    assertFalse(window.active(7))
    window.hold(8, 100)
    assertFalse(window.active(108))
  }
}
