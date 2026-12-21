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
}
