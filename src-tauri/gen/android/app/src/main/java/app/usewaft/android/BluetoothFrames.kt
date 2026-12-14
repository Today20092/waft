package app.usewaft.android

/**
 * How a message crosses Bluetooth (ADR 0022): cut into frames that fit the
 * connection. Each starts with a call number and flags, and the first one then
 * has the message's length.
 */
internal object BluetoothFrames {
  const val MAX_MESSAGE = 24 * 1024
  private const val FIRST = 1
  private const val LAST = 2

  /** Cuts [message] for a connection with this [mtu]. */
  fun cut(call: Byte, message: ByteArray, mtu: Int): List<ByteArray> {
    val size = minOf(mtu - 3, 512)
    val frames = mutableListOf<ByteArray>()
    var at = 0
    do {
      val first = at == 0
      val head = if (first) 6 else 2
      val end = minOf(message.size, at + size - head)
      val flags = (if (first) FIRST else 0) or (if (end == message.size) LAST else 0)
      val frame = ByteArray(head + end - at)
      frame[0] = call
      frame[1] = flags.toByte()
      if (first) for (i in 0 until 4) frame[2 + i] = (message.size ushr (24 - 8 * i)).toByte()
      message.copyInto(frame, head, at, end)
      frames += frame
      at = end
    } while (at < message.size)
    return frames
  }

  /** Puts one message together. */
  class Reader {
    var call: Byte = 0
      private set
    private var message: ByteArray? = null
    private var filled = 0

    /**
     * Takes the next frame, and returns the message once it is whole.
     * @throws IllegalArgumentException for a frame out of place or a message too long.
     */
    fun add(frame: ByteArray): ByteArray? {
      require(frame.size >= 2) { "a short frame" }
      val flags = frame[1].toInt()
      val first = flags and FIRST != 0
      require(first == (message == null)) { "a frame out of place" }
      if (first) {
        require(frame.size >= 6) { "a short frame" }
        val size = (2 until 6).fold(0L) { n, i -> n shl 8 or (frame[i].toLong() and 0xff) }
        require(size in 1..MAX_MESSAGE) { "a message of $size bytes" }
        call = frame[0]
        message = ByteArray(size.toInt())
      }
      val whole = message!!
      val head = if (first) 6 else 2
      val length = frame.size - head
      val last = flags and LAST != 0
      require(frame[0] == call && filled + length <= whole.size) { "a frame out of place" }
      frame.copyInto(whole, filled, head)
      filled += length
      require(last == (filled == whole.size)) { "a message cut short" }
      return if (last) whole else null
    }
  }
}
