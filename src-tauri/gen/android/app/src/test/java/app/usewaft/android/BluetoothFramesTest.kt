package app.usewaft.android

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class BluetoothFramesTest {
  private fun message(size: Int) = ByteArray(size) { it.toByte() }

  private fun read(frames: List<ByteArray>): ByteArray? {
    val reader = BluetoothFrames.Reader()
    frames.dropLast(1).forEach { assertNull(reader.add(it)) }
    return reader.add(frames.last())
  }

  @Test
  fun aMessageOfAnySizeComesBackWhole() {
    // Around one frame of the smallest connection (20 bytes) and of the largest (512).
    for (mtu in listOf(23, 185, 517)) {
      for (size in listOf(1, 13, 14, 15, 32, 33, 505, 506, 507, BluetoothFrames.MAX_MESSAGE)) {
        val frames = BluetoothFrames.cut(7, message(size), mtu)
        frames.forEach { assert(it.size <= minOf(mtu - 3, 512)) }
        assertArrayEquals("$size bytes, MTU $mtu", message(size), read(frames))
      }
    }
  }

  @Test
  fun theFormatIsTheOneInTheAdr() {
    val frames = BluetoothFrames.cut(9, message(15), 23)
    assertArrayEquals(byteArrayOf(9, 1, 0, 0, 0, 15), frames[0].copyOf(6))
    assertArrayEquals(byteArrayOf(9, 2, 14), frames[1])
    assertEquals(3, BluetoothFrames.cut(9, message(1), 23).single()[1].toInt())
  }

  @Test
  fun aFrameOutOfPlaceEndsTheCall() {
    val (first, second, last) = BluetoothFrames.cut(7, message(40), 23)
    val wrong = listOf(
      listOf(second),
      listOf(first, first),
      listOf(first, last),
      listOf(first, second.copyOf().also { it[0] = 8 }),
      listOf(byteArrayOf(7)),
      listOf(byteArrayOf(7, 3, 0, 0)),
      listOf(byteArrayOf(7, 3, 0, 0, 0, 0)),
      listOf(byteArrayOf(7, 1, 0, 0, 0x60, 1)),
      listOf(byteArrayOf(7, 1, -1, -1, -1, -1)),
      // More than it said, and less.
      listOf(byteArrayOf(7, 3, 0, 0, 0, 1, 1, 2)),
      listOf(byteArrayOf(7, 3, 0, 0, 0, 2, 1)),
    )
    for (frames in wrong) {
      val reader = BluetoothFrames.Reader()
      assertThrows(IllegalArgumentException::class.java) { frames.forEach { reader.add(it) } }
    }
  }
}
