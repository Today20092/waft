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

  @Test fun aBurstPostsFirstAndLatestPerTagAndNeverRevivesAnOldResult() {
    val posted = mutableListOf<Int>()
    val timers = mutableListOf<() -> Unit>()
    val updates = ResultUpdates<Int>({ timers.add(it) }, { posted.add(it) })
    fun tick() {
      val ready = timers.toList()
      timers.clear()
      ready.forEach { it() }
    }
    repeat(100) { updates.update("a", it) }
    updates.update("b", 100)
    updates.update("b", 101)
    updates.remove("b")
    assertEquals(listOf(0, 100), posted)
    tick()
    assertEquals(listOf(0, 100, 99), posted)
    updates.update("a", 102)
    updates.clear()
    tick()
    assertEquals(listOf(0, 100, 99), posted)
  }

  @Test fun aDelayedPushCannotCoverASpecificAlert() {
    assertFalse(showWaiting(true, true, true, false, specific = true))
    assertFalse(showWaiting(true, true, false, false, specific = false))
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
