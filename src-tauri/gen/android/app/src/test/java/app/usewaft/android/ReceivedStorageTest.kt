package app.usewaft.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ReceivedStorageTest {
  @get:Rule val folder = TemporaryFolder()

  @Test fun missingListingIsAnError() {
    assertThrows(IllegalStateException::class.java) {
      null.readListing { it.moveToFirst() }
    }
  }

  @Test fun failedFileReplacementLeavesBothExistingFilesAlone() {
    val old = folder.newFile("photo.jpg").apply { writeText("old") }
    val neighbor = folder.newFile("photo.jpg.waft-replaced").apply { writeText("mine") }
    val missing = folder.root.resolve("photo.jpg.part")
    assertThrows(IllegalStateException::class.java) { publishFile(missing, old.name, replace = true) }
    assertEquals("old", old.readText())
    assertEquals("mine", neighbor.readText())
  }

  @Test fun aFileThatArrivedLateIsLeftAlone() {
    val old = folder.newFile("photo.jpg").apply { writeText("mine") }
    val part = folder.newFile("photo.jpg.part").apply { writeText("new") }
    assertThrows(IllegalStateException::class.java) { publishFile(part, old.name, replace = false) }
    assertEquals("mine", old.readText())
    assertEquals("new", part.readText())
  }

  @Test fun aProviderRefusingEitherRenameKeepsTheOriginal() {
    for (refused in listOf("old", "part")) {
      val files = mutableMapOf("old" to "photo.jpg", "part" to "photo.jpg.part")
      assertThrows(IllegalStateException::class.java) {
        publishDocument("part", "old", "photo.jpg",
          rename = { id, name ->
            if (id == refused) null else id.also { files[it] = name }
          },
          delete = { files.remove(it) },
        )
      }
      assertEquals("photo.jpg", files["old"])
      assertEquals("photo.jpg.part", files["part"])
    }
  }

  @Test fun replacementDeletesOnlyTheMovedDocument() {
    val deleted = mutableListOf<String>()
    val saved = publishDocument("part", "old", "photo.jpg",
      rename = { _, name -> name },
      delete = { deleted.add(it) },
    )
    assertEquals("photo.jpg", saved)
    assertEquals(listOf("photo.jpg.waft-replaced"), deleted)
  }
}
