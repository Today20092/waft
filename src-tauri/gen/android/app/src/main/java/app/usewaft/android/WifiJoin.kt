package app.usewaft.android

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import androidx.annotation.RequiresApi
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import java.net.Inet4Address

@InvokeArg
class JoinArgs {
  lateinit var ssid: String
  var password: String? = null
  var wpa3Only: Boolean = false
  lateinit var gateway: String
}

/** A temporary, app-only Wi-Fi request. Everything runs on the main thread,
 * including the callback, so a late answer cannot adopt a later request. */
@RequiresApi(29)
internal class WifiJoin(
  context: Context,
  private val handler: Handler,
  private val changed: () -> Unit,
) {
  private val cm = context.getSystemService(ConnectivityManager::class.java)
  private var current: Request? = null
  val busy get() = current != null

  fun start(invoke: Invoke) {
    if (busy || cm.boundNetworkForProcess != null) return invoke.reject("Another network is in use.")
    val args = invoke.parseArgs(JoinArgs::class.java)
    val password = args.password ?: return invoke.reject("The Wi-Fi network needs a password.")
    val request = Request(invoke, args.gateway)
    current = request
    try {
      val spec = WifiNetworkSpecifier.Builder().setSsid(args.ssid)
      if (args.wpa3Only) spec.setWpa3Passphrase(password) else spec.setWpa2Passphrase(password)
      val network = NetworkRequest.Builder()
        .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
        .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        .setNetworkSpecifier(spec.build())
        .build()
      // Android's timeout ends at onAvailable. Ours includes getting an address.
      handler.postDelayed(request.timeout, 75_000)
      cm.requestNetwork(network, request, handler, 70_000)
      request.registered = true
    } catch (_: RuntimeException) {
      // Never put the specifier or credentials in an error.
      request.close()
    }
  }

  fun leave() {
    current?.close()
  }

  private inner class Request(
    private var waiting: Invoke?,
    private val gateway: String,
  ) : ConnectivityManager.NetworkCallback() {
    var registered = false
    private var bound: Network? = null
    val timeout = Runnable { close() }

    override fun onAvailable(network: Network) {
      if (current !== this || network == bound) return
      // Before any new UDP socket opens, even when mobile data stays on.
      if (bound != null || cm.boundNetworkForProcess != null || !cm.bindForWaft(network)) return close()
      bound = network
      changed()
    }

    override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
      if (current !== this || network != bound) return
      val reply = waiting ?: return
      if (properties.linkAddresses.none { it.address is Inet4Address }) return
      // A peer cannot use a handover to dial another host on the LAN. On
      // local-only Wi-Fi, Android can provide DHCP but no default route.
      val router = properties.routes.firstOrNull { it.isDefaultRoute && it.gateway is Inet4Address }
        ?.gateway ?: if (Build.VERSION.SDK_INT >= 30) properties.dhcpServerAddress else null
      if (router == null) return
      if (router.hostAddress != gateway) return close()
      handler.removeCallbacks(timeout)
      waiting = null
      reply.resolve()
    }

    override fun onUnavailable() {
      registered = false // Android has already released the request.
      close()
    }

    override fun onLost(network: Network) {
      if (network == bound) close()
    }

    fun close() {
      if (current !== this) return
      current = null
      handler.removeCallbacks(timeout)
      if (bound != null && cm.boundNetworkForProcess == bound) cm.bindForWaft(null)
      if (registered) {
        try {
          cm.unregisterNetworkCallback(this)
        } catch (_: RuntimeException) {
          // Android already released the network or revoked access.
        }
      }
      if (bound != null) changed()
      waiting?.reject("Couldn’t join the other phone’s Wi-Fi network.")
      waiting = null
    }
  }
}
