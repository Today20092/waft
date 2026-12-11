package app.usewaft.android

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import app.tauri.plugin.JSObject

/**
 * The offline network: a Wi-Fi network without internet this phone hosts
 * (Android 8+, LocalOnlyHotspot), for two devices that share no network. The
 * other one joins it from a QR code, and Nearby and direct transfers run over
 * it. [changed] tells the core the network changed; [stopped] that Android or
 * the user stopped it.
 */
internal class OfflineHotspot(
  private val app: Context,
  private val handler: Handler,
  private val changed: () -> Unit,
  private val stopped: () -> Unit,
) {
  /** The network while it runs. */
  private var reservation: WifiManager.LocalOnlyHotspotReservation? = null

  /** Its name, password and security while it runs, else null. */
  val running: JSObject? get() = reservation?.let(::info)

  /** Starts it; Android answers on [handler] with its details or why it couldn't. */
  fun start(started: (JSObject) -> Unit, failed: (String) -> Unit) {
    val wifi = app.getSystemService(WifiManager::class.java)
    try {
      wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
        override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
          this@OfflineHotspot.reservation = reservation
          // Not the default network, so no callback fires: rebind iroh to the new interface.
          changed()
          started(info(reservation))
        }

        // Android or the user stopped it: the offline network sheet stops showing its QR code.
        override fun onStopped() {
          reservation = null
          changed()
          stopped()
        }

        override fun onFailed(reason: Int) = failed(
          if (reason == ERROR_INCOMPATIBLE_MODE) "Turn off this phone's hotspot or tethering, then try again."
          else "Android couldn't start the network (error $reason)."
        )
      }, handler)
    } catch (e: Exception) {
      // Android 8 to 12 also want Location turned on.
      failed(e.message ?: "Android couldn't start the network.")
    }
  }

  /** Stops it, if it runs. Returns whether it ran. */
  fun stop(): Boolean {
    val ran = reservation != null
    reservation?.close()
    reservation = null
    return ran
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
