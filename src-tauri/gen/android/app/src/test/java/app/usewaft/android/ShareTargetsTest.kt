package app.usewaft.android

import org.junit.Assert.assertEquals
import org.junit.Test

class ShareTargetsTest {
  // #726: 600 photos shared at once dropped the access to the save folder.
  @Test fun aLargeShareLeavesRoomForTheFolders() {
    assertEquals(509, accessToKeep(files = 600, folders = 3, sdk = 35))
    assertEquals(125, accessToKeep(files = 600, folders = 3, sdk = 29))
    assertEquals(2, accessToKeep(files = 2, folders = 3, sdk = 35))
    assertEquals(0, accessToKeep(files = 2, folders = 600, sdk = 35))
  }
}
