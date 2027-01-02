package app.usewaft.android

import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import java.util.concurrent.CompletableFuture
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

  @Test fun aListingThatIsNotWholeIsAnError() {
    requireWholeListing(loading = false, error = null)
    for ((loading, error) in listOf(true to null, false to "offline")) {
      assertThrows(IllegalStateException::class.java) { requireWholeListing(loading, error) }
    }
  }

  @Test fun unfinishedFilesNeverShareAFile() {
    val files = List(3) { freeFile(folder.root, "photo.jpg.part").name }
    assertEquals(listOf("photo.jpg.part", "photo.jpg (2).part", "photo.jpg (3).part"), files)
  }

  @Test fun publishingNeverOverwritesAnUnfinishedFile() {
    repeat(50) { round ->
      val name = "$round.jpg.part"
      val part = object : File(folder.root, "$name.part") {
        // Android's rename replaces an existing file, even when the test runs on Windows.
        override fun renameTo(dest: File): Boolean {
          Files.move(toPath(), dest.toPath(), REPLACE_EXISTING)
          return true
        }
      }
      part.writeText("saved")
      val unfinished = CompletableFuture.supplyAsync { freeFile(folder.root, name) }
      val saved = runCatching { publishFile(part, name, replace = false) }.getOrDefault(part)
      assertEquals("", unfinished.join().readText())
      assertEquals("saved", saved.readText())
    }
  }

  @Test fun onlyOneOfTwoReceivesTakesAName() {
    repeat(50) { round ->
      val parts = List(4) { folder.newFile("$round-$it.part").apply { writeText("$it") } }
      val saved = parts.parallelStream()
        .map { runCatching { publishFile(it, "$round.jpg", replace = false) }.isSuccess }
        .filter { it }
        .count()
      assertEquals(1, saved)
      assertEquals(3, parts.count { it.exists() })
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
