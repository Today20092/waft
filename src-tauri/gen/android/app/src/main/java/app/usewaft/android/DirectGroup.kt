package app.usewaft.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pManager
import android.os.Handler
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import app.tauri.plugin.JSObject
import java.util.UUID

/** A temporary Wi-Fi Direct group that ordinary Wi-Fi clients can join. */
@RequiresApi(29)
internal class DirectGroup(
  private val app: Context,
  private val handler: Handler,
  private val manager: WifiP2pManager,
  private val ready: (JSObject, String) -> Unit,
  private val lost: () -> Unit,
) : BroadcastReceiver(), WifiP2pManager.ActionListener {
  // DIRECT- followed by two letters or digits is mandatory. A fresh name
  // also distinguishes our group from another app's, even during teardown.
  private val ssid = "DIRECT-${UUID.randomUUID().toString().take(8)}-Waft"
  private val password = UUID.randomUUID().toString()
  private var channel: WifiP2pManager.Channel? = null
  private var registered = false
  private var active = false
  private var retries = 0
  private var stopping = false
  private val deadline = Runnable { close() }

  fun start() {
    try {
      val ch = manager.initialize(app, handler.looper) { lost() } ?: return lost()
      channel = ch
      val changes = IntentFilter(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION)
      ContextCompat.registerReceiver(app, this, changes, ContextCompat.RECEIVER_NOT_EXPORTED)
      registered = true
      create()
    } catch (_: RuntimeException) {
      close()
      lost()
    }
  }

  private fun create() {
    val ch = channel ?: return
    if (stopping) return close()
    try {
      val config = WifiP2pConfig.Builder().setNetworkName(ssid).setPassphrase(password).build()
      // Success means Android accepted the request. The group can come up later.
      manager.createGroup(ch, config, this)
    } catch (_: RuntimeException) {
      close()
      lost()
    }
  }

  override fun onSuccess() = checkGroup()

  override fun onFailure(reason: Int) {
    // removeGroup is asynchronous. A queued send may get here while
    // Android is still dismantling the previous group.
    if (!stopping && reason == WifiP2pManager.BUSY && retries++ < 3) {
      handler.postDelayed(::create, 500)
      return
    }
    close()
    lost()
  }

  override fun onReceive(context: Context, intent: Intent) = checkGroup()

  private fun checkGroup() {
    val ch = channel ?: return
    try {
      manager.requestGroupInfo(ch) { group ->
        if (channel !== ch) return@requestGroupInfo
        val ours = group != null && group.isGroupOwner && group.networkName == ssid
        when {
          ours && stopping -> {
            try {
              manager.removeGroup(ch, null)
            } catch (_: RuntimeException) {
              // Android may have switched Wi-Fi off or revoked access.
            } finally {
              close()
            }
          }
          ours && !active -> {
            active = true
            ready(JSObject().apply {
              put("ssid", ssid)
              put("password", password)
              put("wpa3Only", false)
            }, group.getInterface())
          }
          !ours && active -> {
            close()
            lost()
          }
        }
      }
    } catch (_: RuntimeException) {
      close()
      lost()
    }
  }

  fun stop() {
    if (channel == null || stopping) return
    stopping = true
    // Even a cancelled start can still form a group. Keep listening briefly
    // and only remove it after Android confirms it belongs to this request.
    handler.postDelayed(deadline, 10_000)
    checkGroup()
  }

  private fun close() {
    handler.removeCallbacks(deadline)
    if (registered) app.unregisterReceiver(this)
    registered = false
    val ch = channel ?: return
    channel = null
    try {
      ch.close()
    } catch (_: RuntimeException) {
      // A lost channel can already be closed.
    }
  }
}
