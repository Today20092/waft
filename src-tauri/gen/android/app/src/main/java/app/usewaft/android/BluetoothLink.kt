package app.usewaft.android

import android.annotation.SuppressLint
import android.app.Activity
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelUuid
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import java.util.UUID

/**
 * The Bluetooth half of a Peer link (ADR 0025): shows this phone and looks for
 * others, and carries one message and its answer between two of them. The core
 * decides everything else (`peer_link.rs`).
 *
 * One for the process, like [NetworkWatch]: the core outlives the Activity.
 * Everything runs on [handler]'s thread; Android's callbacks move there first.
 */
@SuppressLint("MissingPermission") // [allowed] is checked before the radios start.
internal object BluetoothLink {
  interface Listener {
    /** A phone with Waft is advertising. */
    fun seen(peer: String, hint: ByteArray?)

    /** A phone called this one: [answer] it with this [id]. */
    fun called(id: Long, peer: String, request: ByteArray)

    /** It hung up before the answer. */
    fun callerGone(id: Long)
  }

  private const val TAG = "waft-bluetooth"
  private val SERVICE = UUID.fromString("30f2605b-7c40-4055-892a-fc89d3c80bff")
  private val REQUEST = UUID.fromString("fee487a8-3e01-496d-a38c-b14fb11ed6c0")
  private val ANSWER = UUID.fromString("f534f067-b50c-4be3-ab4e-790eec9b8442")

  /** Bluetooth's own descriptor to subscribe with. */
  private val SUBSCRIBE = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")

  private const val DEFAULT_MTU = 23
  private const val MAX_MTU = 517
  private const val REPORT_EVERY_MS = 3_000L

  /** Android stops answering after five scan starts in 30 seconds. */
  private const val SCAN_AGAIN_MS = 30_000L

  /** How long a phone may stay connected without a call. */
  private const val REQUEST_WAIT_MS = 20_000L
  private const val MAX_CALLERS = 8
  private const val MAX_DEVICES = 256

  private val thread = HandlerThread(TAG).apply { start() }
  private val handler = Handler(thread.looper)

  private lateinit var app: Context
  @Volatile private var listener: Listener? = null

  private val manager get() = app.getSystemService(BluetoothManager::class.java)
  private val adapter: BluetoothAdapter? get() = manager?.adapter

  /** Whether this phone can do it at all: Android 10+ and Bluetooth LE. */
  fun supported(context: Context) = Build.VERSION.SDK_INT >= 29 &&
    context.packageManager.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)

  private fun allowed() = supported(app) && permissions().all {
    ContextCompat.checkSelfPermission(app, it) == PackageManager.PERMISSION_GRANTED
  }

  /** Android 12+ has Bluetooth's own permissions; older ones ask for location. */
  private fun permissions() = if (Build.VERSION.SDK_INT >= 31) {
    listOf(
      "android.permission.BLUETOOTH_SCAN",
      "android.permission.BLUETOOTH_ADVERTISE",
      "android.permission.BLUETOOTH_CONNECT",
    )
  } else {
    listOf("android.permission.ACCESS_FINE_LOCATION")
  }

  /** Reports to the newest plugin instance, whose native calls don't need its Activity. */
  @Synchronized
  fun start(latest: Listener, context: Context) {
    val started = listener != null
    listener = latest
    if (started) return
    app = context
    ContextCompat.registerReceiver(
      app,
      object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
          val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, -1)
          if (state == BluetoothAdapter.STATE_ON) handler.post(::refresh)
          if (state == BluetoothAdapter.STATE_TURNING_OFF || state == BluetoothAdapter.STATE_OFF) {
            handler.post(::turnedOff)
          }
        }
      },
      IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED),
      ContextCompat.RECEIVER_NOT_EXPORTED,
    )
  }

  /** A saved opt-in can outlive Android's permission. In that case the
   * setting won't change again when the user grants it, so retry now. */
  fun permissionGranted(activity: Activity) {
    if (adapter?.isEnabled == false) {
      activity.startActivity(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE))
    } else {
      handler.post(::refresh)
    }
  }

  // --- Showing this phone, and looking for others ---

  /** Whether the core wants this phone shown, and with which hint. */
  private var visible = false
  private var hint: ByteArray? = null

  private var advertising: AdvertiseCallback? = null
  private var scanning: ScanCallback? = null

  /** The phones heard lately. Android dials the object it heard, not a bare address. */
  private val devices = object : LinkedHashMap<String, BluetoothDevice>(16, 0.75f, true) {
    override fun removeEldestEntry(eldest: Map.Entry<String, BluetoothDevice>) = size > MAX_DEVICES
  }
  private val reported = HashMap<String, Long>()

  fun setVisible(visible: Boolean, hint: ByteArray?) {
    handler.post {
      this.visible = visible
      this.hint = hint
      refresh()
    }
  }

  /** Makes the radios do what is wanted now. */
  private fun refresh() {
    stopAdvertising()
    val ready = visible && allowed() && adapter?.isEnabled == true
    if (!ready) {
      stopScanning()
      closeServerIfIdle()
      return
    }
    try {
      openServer()
      advertise()
      scan()
    } catch (e: Exception) {
      // Bluetooth went off, or its permission went, in between.
      Log.w(TAG, "can't start", e)
    }
  }

  private fun turnedOff() {
    advertising = null
    scanning = null
    devices.clear()
    calls.values.toList().forEach { it.fail("Bluetooth was turned off.") }
    callers.values.toList().forEach { gone(it) }
    try {
      server?.close()
    } catch (e: Exception) {
      Log.d(TAG, "close", e)
    }
    server = null
  }

  private fun advertise() {
    val advertiser = adapter?.bluetoothLeAdvertiser ?: return
    val service = ParcelUuid(SERVICE)
    val settings = AdvertiseSettings.Builder()
      .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
      .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
      .setConnectable(true)
      .build()
    val callback = object : AdvertiseCallback() {
      override fun onStartFailure(errorCode: Int) {
        Log.w(TAG, "can't advertise: error $errorCode")
      }
    }
    val answer = AdvertiseData.Builder().apply { hint?.let { addServiceData(service, it) } }
    advertiser.startAdvertising(
      settings,
      AdvertiseData.Builder().addServiceUuid(service).build(),
      answer.build(),
      callback,
    )
    advertising = callback
  }

  private fun stopAdvertising() {
    val callback = advertising ?: return
    advertising = null
    try {
      adapter?.bluetoothLeAdvertiser?.stopAdvertising(callback)
    } catch (e: Exception) {
      Log.d(TAG, "stop advertising", e)
    }
  }

  /**
   * Runs on while this phone is shown: each start counts towards Android's limit.
   * shortcut: after 30 minutes Android makes a scan passive; start it again then
   * if people ever keep Waft open that long to find someone.
   */
  private fun scan() {
    if (scanning != null) return
    val scanner = adapter?.bluetoothLeScanner ?: return
    val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE)).build()
    val settings = ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_BALANCED).build()
    val callback = object : ScanCallback() {
      override fun onScanResult(callbackType: Int, result: ScanResult) {
        handler.post { if (scanning === this) heard(result) }
      }

      override fun onScanFailed(errorCode: Int) {
        Log.w(TAG, "can't scan: error $errorCode")
        handler.post {
          if (scanning === this) scanning = null
          handler.removeCallbacks(scanAgain)
          handler.postDelayed(scanAgain, SCAN_AGAIN_MS)
        }
      }
    }
    scanning = callback
    scanner.startScan(listOf(filter), settings, callback)
  }

  private val scanAgain = Runnable { if (visible && scanning == null) refresh() }

  private fun stopScanning() {
    handler.removeCallbacks(scanAgain)
    reported.clear()
    val callback = scanning ?: return
    scanning = null
    try {
      adapter?.bluetoothLeScanner?.stopScan(callback)
    } catch (e: Exception) {
      Log.d(TAG, "stop scan", e)
    }
  }

  private fun heard(result: ScanResult) {
    val peer = result.device.address
    val hint = result.scanRecord?.getServiceData(ParcelUuid(SERVICE))?.takeIf { it.size == 8 }
    devices[peer] = result.device
    val now = SystemClock.elapsedRealtime()
    val key = peer + hint?.contentToString()
    if (now - (reported[key] ?: -REPORT_EVERY_MS) < REPORT_EVERY_MS) return
    if (reported.size >= MAX_DEVICES) reported.clear()
    reported[key] = now
    listener?.seen(peer, hint)
  }

  // --- Answering calls ---

  private var server: BluetoothGattServer? = null

  private class Caller(val device: BluetoothDevice) {
    var mtu = DEFAULT_MTU
    var subscribed = false
    var reader = BluetoothFrames.Reader()

    /** The call waiting for the core's answer, or whose answer is on its way. */
    var id: Long? = null

    /** That call's own number, which its answer repeats. */
    var call: Byte = 0
    val frames = ArrayDeque<ByteArray>()
  }

  private val callers = HashMap<String, Caller>()
  private var lastId = 0L

  private fun openServer() {
    if (server != null) return
    val service = BluetoothGattService(SERVICE, BluetoothGattService.SERVICE_TYPE_PRIMARY)
    service.addCharacteristic(
      BluetoothGattCharacteristic(
        REQUEST,
        BluetoothGattCharacteristic.PROPERTY_WRITE,
        BluetoothGattCharacteristic.PERMISSION_WRITE,
      )
    )
    val answer = BluetoothGattCharacteristic(ANSWER, BluetoothGattCharacteristic.PROPERTY_INDICATE, 0)
    answer.addDescriptor(
      BluetoothGattDescriptor(
        SUBSCRIBE,
        BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE,
      )
    )
    service.addCharacteristic(answer)
    server = manager?.openGattServer(app, serverCallback)?.also { it.addService(service) }
  }

  /** Once hidden, the server stays only for the calls under way. */
  private fun closeServerIfIdle() {
    if (visible || callers.values.any { it.id != null }) return
    callers.clear()
    try {
      server?.close()
    } catch (e: Exception) {
      Log.d(TAG, "close", e)
    }
    server = null
  }

  private val serverCallback = object : BluetoothGattServerCallback() {
    override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
      handler.post {
        if (newState == BluetoothProfile.STATE_CONNECTED) {
          connected(device)
        } else {
          callers[device.address]?.let(::gone)
        }
      }
    }

    override fun onMtuChanged(device: BluetoothDevice, mtu: Int) {
      handler.post { callers[device.address]?.mtu = mtu }
    }

    override fun onCharacteristicWriteRequest(
      device: BluetoothDevice,
      requestId: Int,
      characteristic: BluetoothGattCharacteristic,
      preparedWrite: Boolean,
      responseNeeded: Boolean,
      offset: Int,
      value: ByteArray?,
    ) {
      val whole = characteristic.uuid == REQUEST && !preparedWrite && offset == 0
      handler.post {
        val taken = whole && value != null && wrote(device, value)
        if (responseNeeded) respond(device, requestId, taken)
        if (!taken) hangUpOn(device)
      }
    }

    override fun onDescriptorWriteRequest(
      device: BluetoothDevice,
      requestId: Int,
      descriptor: BluetoothGattDescriptor,
      preparedWrite: Boolean,
      responseNeeded: Boolean,
      offset: Int,
      value: ByteArray?,
    ) {
      handler.post {
        val caller = callers[device.address]
        caller?.subscribed = value.contentEquals(BluetoothGattDescriptor.ENABLE_INDICATION_VALUE)
        if (responseNeeded) respond(device, requestId, caller != null)
      }
    }

    override fun onNotificationSent(device: BluetoothDevice, status: Int) {
      handler.post {
        val caller = callers[device.address] ?: return@post
        if (status == BluetoothGatt.GATT_SUCCESS) sendNext(caller) else hangUpOn(device)
      }
    }
  }

  private fun respond(device: BluetoothDevice, request: Int, ok: Boolean) {
    val status = if (ok) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE
    server?.sendResponse(device, request, status, 0, null)
  }

  private fun connected(device: BluetoothDevice) {
    // Said again for a connection both phones use.
    if (callers.containsKey(device.address)) return
    if (callers.size >= MAX_CALLERS) {
      server?.cancelConnection(device)
      return
    }
    val caller = Caller(device)
    callers[device.address] = caller
    dropIfIdle(caller)
  }

  /** Nobody keeps a place here without a call, unless this phone calls it meanwhile. */
  private fun dropIfIdle(caller: Caller) {
    val device = caller.device
    handler.postDelayed({
      val idle = callers[device.address] === caller && caller.id == null
      if (idle && calls.values.none { it.device.address == device.address }) hangUpOn(device)
    }, REQUEST_WAIT_MS)
  }

  /** A frame of a request. Returns whether it was in place. */
  private fun wrote(device: BluetoothDevice, frame: ByteArray): Boolean {
    val caller = callers[device.address] ?: return false
    // Hidden: only the calls under way go on.
    if (!visible) return false
    val request = try {
      caller.reader.add(frame) ?: return true
    } catch (e: IllegalArgumentException) {
      Log.d(TAG, "a bad request", e)
      return false
    }
    // Two phones that call each other share one connection, which may carry one
    // call after another.
    caller.id?.let { listener?.callerGone(it) }
    caller.frames.clear()
    val id = ++lastId
    caller.id = id
    caller.call = caller.reader.call
    caller.reader = BluetoothFrames.Reader()
    devices[device.address] = device
    listener?.called(id, device.address, request)
    return true
  }

  /** The core's answer to call [id]; null hangs up. */
  fun answer(id: Long, answer: ByteArray?) {
    handler.post {
      val caller = callers.values.firstOrNull { it.id == id } ?: return@post
      if (answer == null || !caller.subscribed) return@post hangUpOn(caller.device)
      caller.frames += BluetoothFrames.cut(caller.call, answer, caller.mtu)
      sendNext(caller)
    }
  }

  private fun sendNext(caller: Caller) {
    val frame = caller.frames.removeFirstOrNull()
    if (frame == null) {
      // Sent: the caller hangs up.
      caller.id = null
      dropIfIdle(caller)
      closeServerIfIdle()
      return
    }
    val server = server ?: return
    val answer = server.getService(SERVICE)?.getCharacteristic(ANSWER) ?: return
    val sent = if (Build.VERSION.SDK_INT >= 33) {
      server.notifyCharacteristicChanged(caller.device, answer, true, frame) ==
        BluetoothStatusCodes.SUCCESS
    } else {
      @Suppress("DEPRECATION")
      answer.value = frame
      @Suppress("DEPRECATION")
      server.notifyCharacteristicChanged(caller.device, answer, true)
    }
    if (!sent) hangUpOn(caller.device)
  }

  private fun hangUpOn(device: BluetoothDevice) {
    server?.cancelConnection(device)
    callers[device.address]?.let(::gone)
  }

  private fun gone(caller: Caller) {
    callers.remove(caller.device.address)
    caller.id?.let { listener?.callerGone(it) }
    caller.id = null
    closeServerIfIdle()
  }

  // --- Calling ---

  private val calls = linkedMapOf<Long, Call>()

  /** Sends [request] to [peer], and gives its one answer, or why there is none. */
  fun call(
    id: Long,
    peer: String,
    request: ByteArray,
    answered: (ByteArray) -> Unit,
    failed: (String) -> Unit,
  ) {
    handler.post {
      val device = devices[peer]
      if (device == null || !allowed() || adapter?.isEnabled != true) {
        failed("That phone is out of Bluetooth range.")
        return@post
      }
      // Android shares one GATT connection per phone. A probe must not
      // interrupt the handover while the person is answering the Wi-Fi dialog.
      val busy = calls.values.any { it.device == device }
      val call = Call(id, device, request, answered, failed)
      calls[id] = call
      if (!busy) call.dial()
    }
  }

  /** The core no longer wants the answer. */
  fun hangUp(id: Long) {
    handler.post { calls[id]?.fail("cancelled") }
  }

  /** One call: connect, agree on a frame size, subscribe, write, and read the answer. */
  private class Call(
    private val id: Long,
    val device: BluetoothDevice,
    request: ByteArray,
    private val answered: (ByteArray) -> Unit,
    private val failed: (String) -> Unit,
  ) : BluetoothGattCallback() {
    private val message = request
    private var gatt: BluetoothGatt? = null
    private var mtu = DEFAULT_MTU
    private var discovering = false
    private var up = false
    private var tries = 0
    private val frames = ArrayDeque<ByteArray>()
    private val reader = BluetoothFrames.Reader()

    fun dial() {
      tries++
      gatt = try {
        device.connectGatt(
          app, false, this, BluetoothDevice.TRANSPORT_LE, BluetoothDevice.PHY_LE_1M_MASK, handler,
        )
      } catch (e: Exception) {
        Log.w(TAG, "can't connect", e)
        null
      }
      if (gatt == null) fail("Bluetooth couldn't connect.")
    }

    private val live get() = calls[id] === this

    fun fail(reason: String) {
      if (!live) return
      finish()
      failed(reason)
    }

    private fun finish() {
      calls.remove(id)
      release()
      if (tries > 0) handler.post {
        // Turning Bluetooth off or cancelling can also remove waiting calls.
        val next = calls.values.firstOrNull { it.device == device }
        if (next?.tries == 0) next.dial()
      }
    }

    private fun release() {
      val gatt = gatt ?: return
      this.gatt = null
      try {
        gatt.disconnect()
      } catch (_: SecurityException) {
        // Permission was revoked during this call.
      }
      // Closed at once, some phones never send the disconnect.
      handler.postDelayed({
        try {
          gatt.close()
        } catch (_: SecurityException) {
          // Permission was revoked before the delayed close.
        }
      }, 500)
    }

    override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
      if (!live || gatt !== this.gatt) return
      if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
        up = true
        gatt.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH)
        // Android 14+ only honours the first MTU request on a connection.
        // If the other phone called too, the callback may never arrive.
        // Continue with the default frame size in that case.
        if (gatt.requestMtu(MAX_MTU)) {
          handler.postDelayed({ if (live && gatt === this.gatt) discover(gatt) }, 1_000)
        } else {
          discover(gatt)
        }
      } else if (!up && tries < 2) {
        // The first try often fails for no reason (status 133).
        release()
        handler.postDelayed({ if (live) dial() }, 300)
      } else {
        fail("Bluetooth disconnected (status $status).")
      }
    }

    override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
      if (!live || gatt !== this.gatt) return
      if (status == BluetoothGatt.GATT_SUCCESS) this.mtu = mtu
      discover(gatt)
    }

    private fun discover(gatt: BluetoothGatt) {
      // The other phone may change the MTU again later.
      if (discovering) return
      discovering = true
      if (!gatt.discoverServices()) fail("Bluetooth couldn't look for Waft there.")
    }

    override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
      if (!live || gatt !== this.gatt || frames.isNotEmpty()) return
      if (status != BluetoothGatt.GATT_SUCCESS) return fail("Bluetooth couldn't look for Waft there.")
      val answer = gatt.getService(SERVICE)?.getCharacteristic(ANSWER)
      val subscribe = answer?.getDescriptor(SUBSCRIBE)
      if (subscribe == null || !gatt.setCharacteristicNotification(answer, true)) {
        return fail("Waft isn't there any more.")
      }
      frames += BluetoothFrames.cut(id.toByte(), message, mtu)
      val value = BluetoothGattDescriptor.ENABLE_INDICATION_VALUE
      val written = if (Build.VERSION.SDK_INT >= 33) {
        gatt.writeDescriptor(subscribe, value) == BluetoothStatusCodes.SUCCESS
      } else {
        @Suppress("DEPRECATION")
        subscribe.value = value
        @Suppress("DEPRECATION")
        gatt.writeDescriptor(subscribe)
      }
      if (!written) fail("Bluetooth couldn't ask for the answer.")
    }

    override fun onDescriptorWrite(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) =
      wrote(gatt, status)

    override fun onCharacteristicWrite(
      gatt: BluetoothGatt,
      characteristic: BluetoothGattCharacteristic,
      status: Int,
    ) = wrote(gatt, status)

    /** Android takes one write at a time: the next goes once this one is confirmed. */
    private fun wrote(gatt: BluetoothGatt, status: Int) {
      if (!live || gatt !== this.gatt) return
      if (status != BluetoothGatt.GATT_SUCCESS) return fail("Bluetooth refused the message (status $status).")
      val frame = frames.removeFirstOrNull() ?: return
      val request = gatt.getService(SERVICE)?.getCharacteristic(REQUEST)
        ?: return fail("Waft isn't there any more.")
      val type = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
      val written = if (Build.VERSION.SDK_INT >= 33) {
        gatt.writeCharacteristic(request, frame, type) == BluetoothStatusCodes.SUCCESS
      } else {
        @Suppress("DEPRECATION")
        request.value = frame
        request.writeType = type
        @Suppress("DEPRECATION")
        gatt.writeCharacteristic(request)
      }
      if (!written) fail("Bluetooth couldn't send the message.")
    }

    override fun onCharacteristicChanged(
      gatt: BluetoothGatt,
      characteristic: BluetoothGattCharacteristic,
      value: ByteArray,
    ) = read(gatt, value)

    @Deprecated("Android 12 and older call this one")
    override fun onCharacteristicChanged(
      gatt: BluetoothGatt,
      characteristic: BluetoothGattCharacteristic,
    ) {
      @Suppress("DEPRECATION")
      read(gatt, characteristic.value ?: return)
    }

    private fun read(gatt: BluetoothGatt, frame: ByteArray) {
      if (!live || gatt !== this.gatt) return
      val whole = try {
        // Another call's answer, on a connection both phones use.
        if (frame.firstOrNull() != id.toByte()) return
        reader.add(frame) ?: return
      } catch (e: IllegalArgumentException) {
        return fail("The answer was broken: ${e.message}.")
      }
      finish()
      answered(whole)
    }
  }
}
