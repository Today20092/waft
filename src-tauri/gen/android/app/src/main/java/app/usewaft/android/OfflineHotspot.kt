package app.usewaft.android

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import app.tauri.plugin.JSObject

/**
 * The offline network: a Wi-Fi network without internet this phone hosts
 * (Android 8+, with Wi-Fi Direct as a fallback on Android 10+). The other
 * device joins it from a QR code, and Nearby and direct transfers run over
 * it. [changed] tells the core the network changed; [stopped] that Android or
 * the user stopped it.
 */
internal class OfflineHotspot(
  private val app: Context,
  private val handler: Handler,
  private val changed: () -> Unit,
  private val stopped: () -> Unit,
) {
  // Each request owns its callbacks. A late onStarted after Stop must
  // close its own reservation, never replace the next network.
  private var current: Request? = null
  val running: JSObject? get() = current?.details

  fun start(forceDirect: Boolean, started: (JSObject) -> Unit, failed: (String) -> Unit) {
    if (current != null) return failed("A network is already starting or in use. Stop it first.")
    val request = Request(started, failed)
    current = request
    request.begin(forceDirect)
  }

  fun stop(): Boolean {
    val request = current ?: return false
    request.close()
    return true
  }

  private inner class Request(
    val started: (JSObject) -> Unit,
    val failed: (String) -> Unit,
  ) : WifiManager.LocalOnlyHotspotCallback() {
    var details: JSObject? = null
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var direct: DirectGroup? = null
    private val timeout = Runnable { close("Android took too long to start Wi-Fi. Please try again.") }

    fun begin(forceDirect: Boolean) {
      handler.postDelayed(timeout, 25_000)
      if (forceDirect && Build.VERSION.SDK_INT >= 29) return fallback("The hotspot was skipped for this test.")
      try {
        app.getSystemService(WifiManager::class.java).startLocalOnlyHotspot(this, handler)
      } catch (e: SecurityException) {
        // Location must also be switched on with Android 8 to 12.
        close(e.message ?: "Allow access to nearby devices, then try again.")
      } catch (e: Exception) {
        fallback(e.message ?: "Android couldn't start the network.")
      }
    }

    override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
      if (current !== this || direct != null) return reservation.close()
      this.reservation = reservation
      ready(info(reservation))
    }

    override fun onStopped() {
      if (direct == null) close("Android stopped the network.", unexpected = true)
    }

    override fun onFailed(reason: Int) = fallback(
      if (reason == ERROR_INCOMPATIBLE_MODE) "Turn off this phone's hotspot or tethering, then try again."
      else "Android couldn't start the network (error $reason)."
    )

    private fun fallback(reason: String) {
      if (current !== this || direct != null || details != null) return
      if (Build.VERSION.SDK_INT < 29) return close(reason)
      val manager = app.getSystemService(android.net.wifi.p2p.WifiP2pManager::class.java)
        ?: return close(reason)
      val group = DirectGroup(app, handler, manager, ::ready) {
        close("$reason Wi-Fi Direct couldn’t start either.", unexpected = true)
      }
      direct = group
      group.start()
    }

    private fun ready(value: JSObject) {
      if (current !== this || details != null) return
      handler.removeCallbacks(timeout)
      details = value
      // This is not the default network. Ask iroh to find the new interface.
      changed()
      started(value)
    }

    fun close(reason: String = "Network start cancelled.", unexpected: Boolean = false) {
      if (current !== this) return
      current = null
      handler.removeCallbacks(timeout)
      try {
        reservation?.close()
      } catch (_: RuntimeException) {
        // Android may already have torn the hotspot down.
      }
      direct?.stop()
      if (details == null) failed(reason)
      else if (unexpected) {
        changed()
        stopped()
      }
    }
  }

  @Suppress("DEPRECATION")
  private fun info(reservation: WifiManager.LocalOnlyHotspotReservation) = JSObject().apply {
    if (Build.VERSION.SDK_INT >= 30) {
      val config = reservation.softApConfiguration
      put("ssid", config.ssid)
      put("password", config.passphrase)
      // SoftApConfiguration.SECURITY_TYPE_WPA3_SAE: WPA3 only.
      put("wpa3Only", config.securityType == 3)
    } else {
      val config = reservation.wifiConfiguration
      put("ssid", config?.SSID?.removeSurrounding("\""))
      put("password", config?.preSharedKey?.removeSurrounding("\""))
      put("wpa3Only", false)
    }
  }
}
