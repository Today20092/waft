package app.usewaft.android

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.Keep
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.PermissionState
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

@InvokeArg
class PickArgs {
  var media: Boolean = false
}

@InvokeArg
class ShareTextArgs {
  var text: String = ""
}

@InvokeArg
class PushArgs {
  var notifications: Boolean = true
  var enabled: Boolean = false
}

@InvokeArg
class ActiveArgs {
  var active: Boolean = false
  var transfer: Boolean = false
  /** `active` without a push wake's window: what to remember across an update. */
  var steady: Boolean = false
}

@InvokeArg
class ProgressArgs {
  var redact: Boolean = false
  var title: String = ""
  var body: String = ""
  var done: Long = 0
  var total: Long = 0
}

@InvokeArg
class ThemeArgs {
  var theme: String = "system"
}

@InvokeArg
class OpenArgs {
  lateinit var uri: String
}

@InvokeArg
class CreateArgs {
  lateinit var name: String
  var treeUri: String? = null
  /** An unfinished file from an earlier receive to carry on, by URI. */
  var kept: String? = null
}

@InvokeArg
class FinishArgs {
  lateinit var uri: String
  lateinit var name: String
  var treeUri: String? = null
  var keep: Boolean = false
  /** Whether a file with this name may go; otherwise it's an error. */
  var replace: Boolean = false
}

@InvokeArg
class InstallApkArgs {
  lateinit var path: String
}

@InvokeArg
class PermissionArgs {
  /** "notifications", "localNetwork" or "bluetooth". */
  lateinit var permission: String
}

@InvokeArg
class BluetoothVisibleArgs {
  var visible: Boolean = false
  var hint: String? = null
}

@InvokeArg
class BluetoothCallArgs {
  var id: Long = 0
  lateinit var peer: String
  lateinit var request: String
}

@InvokeArg
class BluetoothAnswerArgs {
  var id: Long = 0
  var answer: String? = null
}

/**
 * Android services for the Rust shell (`src-tauri/src/android.rs`): the Tauri
 * commands, activity and permission callbacks, and lifecycle. The work lives
 * in [ReceivedStorage] (received files), [ShareTargets] (shares in and out),
 * [OfflineHotspot], [BluetoothLink], [SelfUpdate], [PresenceService] and [NetworkWatch].
 */
// The annotation must sit on the class: R8 keeps only classes that carry it.
// Its permissions let Tauri remember a refusal, and so tell "ask" from "blocked".
@TauriPlugin(
  permissions = [
    Permission(strings = ["android.permission.POST_NOTIFICATIONS"], alias = "notifications"),
    Permission(strings = ["android.permission.ACCESS_LOCAL_NETWORK"], alias = "localNetwork"),
    // Hosting the offline network: Android 13+ asks for nearby Wi-Fi devices, older ones for location.
    Permission(strings = ["android.permission.NEARBY_WIFI_DEVICES"], alias = "nearbyWifi"),
    // Android 17 may approve the second permission without another dialog,
    // but local sockets still fail until the app asks for it explicitly.
    Permission(
      strings = ["android.permission.NEARBY_WIFI_DEVICES", "android.permission.ACCESS_LOCAL_NETWORK"],
      alias = "offlineWifi",
    ),
    Permission(
      strings = ["android.permission.ACCESS_FINE_LOCATION", "android.permission.ACCESS_COARSE_LOCATION"],
      alias = "location",
    ),
    // Finding phones over Bluetooth: Android 12+; older ones ask for location.
    Permission(
      strings = [
        "android.permission.BLUETOOTH_SCAN",
        "android.permission.BLUETOOTH_ADVERTISE",
        "android.permission.BLUETOOTH_CONNECT",
      ],
      alias = "bluetooth",
    ),
  ]
)
class WaftPlugin(first: Activity) : Plugin(first), BluetoothLink.Listener {
  /** The Activity on screen: a new one after Waft was swiped from Recents and opened again. */
  private var activity = first

  /** Implemented in Rust; keeps this plugin, for [run]. */
  private external fun nativeAttach()

  /** Implemented in Rust; a command's JSON answer, or why it failed. */
  private external fun nativeReply(id: Long, ok: Boolean, data: String)

  /** Runs a command for Rust, with or without an open Activity. Any thread. */
  @Keep // Only Rust calls it: R8 would drop it.
  fun run(id: Long, command: String, args: String) {
    handler.post {
      val reply = { fn: Long, data: String ->
        val ok = fn == 0L
        nativeReply(id, ok, if (ok) data else JSONObject(data).optString("message"))
      }
      val invoke = Invoke(id, command, 0, 1, reply, args, jsonMapper())
      try {
        handle!!.invoke(invoke)
      } catch (e: Exception) {
        val cause = e.cause ?: e
        invoke.reject(cause.message ?: cause.toString())
      }
    }
  }

  /** Whether the preferences [file] has [key]. Any thread. */
  @Keep // Only Rust calls it: R8 would drop it.
  fun preferenceExists(file: String, key: String): Boolean =
    activity.getSharedPreferences(file, Context.MODE_PRIVATE).contains(key)

  /** Whether the preferences [file] is on disk as it is in memory: a write that failed is tried again. */
  @Keep
  fun preferencesSaved(file: String): Boolean =
    activity.getSharedPreferences(file, Context.MODE_PRIVATE).edit().commit()

  /**
   * Deletes the Keystore's key [file] and the preferences it encrypts, of the same name.
   * Keeps them, and says no, when both are there: a restart may open them.
   */
  @Keep
  fun forgetKeystore(file: String): Boolean {
    val keys = java.security.KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    // Android 11 and older also call a key missing when the Keystore fails for a moment.
    val saved = activity.getSharedPreferences(file, Context.MODE_PRIVATE).all.isNotEmpty()
    if (saved && keys.containsAlias(file)) return false
    keys.deleteEntry(file)
    return activity.deleteSharedPreferences(file)
  }

  /** Closes the window and ends the process. */
  @Keep
  fun quit(): Boolean =
    handler.post {
      activity.finishAndRemoveTask()
      android.os.Process.killProcess(android.os.Process.myPid())
    }

  /** Implemented in Rust; tells the iroh endpoint the network changed. */
  private external fun nativeNetworkChanged(network: Long)

  /** Implemented in Rust; what another app shared: SendItems JSON, else text, a contact, and how many files can't be read. */
  private external fun nativeItemsShared(json: String, text: String?, to: String?, unreadable: Int)

  /** Implemented in Rust; a `waft://` link another app opened. */
  private external fun nativeLinkOpened(url: String)

  private external fun nativeNotificationTap(action: String)

  /** Implemented in Rust; whether a VPN takes the local network (Nearby can't work then). */
  private external fun nativeVpnTakesLan(takes: Boolean)

  /** Implemented in Rust; whether the app is on screen (it skips notifications then). */
  private external fun nativeForeground(foreground: Boolean)

  /** Implemented in Rust; Android or the user stopped the offline network. */
  private external fun nativeHotspotStopped()

  /** Implemented in Rust; a phone with Waft was heard over Bluetooth. */
  private external fun nativeBluetoothSeen(peer: String, hint: ByteArray?)

  /** Implemented in Rust; a phone called over Bluetooth, and waits for `answerBluetooth`. */
  private external fun nativeBluetoothCalled(id: Long, peer: String, request: ByteArray)

  /** Implemented in Rust; that phone hung up. */
  private external fun nativeBluetoothCallerGone(id: Long)

  override fun seen(peer: String, hint: ByteArray?) = nativeBluetoothSeen(peer, hint)

  override fun called(id: Long, peer: String, request: ByteArray) = nativeBluetoothCalled(id, peer, request)

  override fun callerGone(id: Long) = nativeBluetoothCallerGone(id)

  /**
   * The process, not the Activity: the core outlives the Activity once Waft is
   * swiped from Recents, and push wakes, the background service and file work
   * then still run (#489). Only pickers, permission dialogs and the window use
   * [activity].
   */
  private val app = first.applicationContext

  init {
    nativeAttach()
    reportNetwork() // Record the route before the core starts dialing.
  }

  private val handler = Handler(Looper.getMainLooper())

  private val storage = ReceivedStorage(app)

  private val shares = ShareTargets(app)

  private val hotspot = OfflineHotspot(app, handler, changed = ::networkChanged, stopped = ::nativeHotspotStopped)
  private val join = if (Build.VERSION.SDK_INT >= 29) WifiJoin(app, handler, ::reportNetwork) else null
  private var wifiPermission: Invoke? = null
  internal val usingWifi get() = hotspot.busy || join?.busy == true

  /** Tells the core the network changed; run by the process-wide [NetworkWatch]. */
  internal fun notifyNetworkNow() {
    nativeVpnTakesLan(vpnTakesLan())
    reportNetwork()
    Push.sync(app)
  }

  private fun reportNetwork() {
    val cm = app.getSystemService(ConnectivityManager::class.java)
    nativeNetworkChanged((cm.boundNetworkForProcess ?: cm.activeNetwork)?.networkHandle ?: 0)
  }

  /**
   * Android drops multicast packets without this lock, which silences Nearby
   * (mDNS) and LocalSend discovery. Held while Waft is on screen, whether or
   * not `PresenceService` runs (it holds its own in the background).
   */
  private val multicastLock by lazy {
    app.getSystemService(WifiManager::class.java)
      ?.createMulticastLock("waft-foreground")
      ?.apply { setReferenceCounted(false) }
  }

  private fun holdMulticast(hold: Boolean) {
    val lock = multicastLock ?: return
    if (hold && !lock.isHeld) lock.acquire()
    if (!hold && lock.isHeld) lock.release()
  }

  override fun load(webView: WebView) {
    WakeService.coreRunning = true
    PhoneNotifications.taps.attach(::nativeNotificationTap)
    NetworkWatch.start(this)
    BluetoothLink.start(this, app)
    // Loaded once the activity is already on screen, after its first onResume.
    nativeForeground(true)
    holdMulticast(true)
    localNetwork = granted(LOCAL_NETWORK)
    handleShare(activity.intent)
  }

  override fun onDestroy(activity: AppCompatActivity) {
    // Opened again before the old one was gone.
    if (activity !== this.activity) return
    holdMulticast(false)
    // The network watch stays: the core outlives the Activity (swiped from
    // Recents) and must still hear of Wi-Fi and mobile data switches.
    cancelWifiPermission()
    join?.leave()
    hotspot.stop(transfer = true)
    if (hotspot.stop(transfer = false)) nativeHotspotStopped()
    NetworkWatch.closed()
  }

  /**
   * Whether a VPN routes everything, or the Wi-Fi's own subnet, through its
   * tunnel: multicast then never reaches the LAN, and Android lets an app out
   * only when the VPN allows bypassing it.
   */
  private fun vpnTakesLan(): Boolean {
    val cm = app.getSystemService(ConnectivityManager::class.java)
    val networks = cm.allNetworks.mapNotNull { n -> cm.getNetworkCapabilities(n)?.let { n to it } }
    val vpn = networks.firstOrNull { it.second.hasTransport(NetworkCapabilities.TRANSPORT_VPN) }
      ?: return false
    val wifi = networks.firstOrNull {
      it.second.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
        !it.second.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
    } ?: return false
    val wifiAddrs = cm.getLinkProperties(wifi.first)?.linkAddresses.orEmpty().map { it.address }
    val routes = cm.getLinkProperties(vpn.first)?.routes.orEmpty()
    return routes.any { r -> r.isDefaultRoute || wifiAddrs.any { r.matches(it) } }
  }

  private fun networkChanged() = NetworkWatch.changed()

  override fun onNewIntent(intent: Intent) = handleShare(intent)

  private fun handleShare(intent: Intent?) {
    when (val shared = shares.read(intent)) {
      is Shared.Link -> nativeLinkOpened(shared.url)
      // Off the main thread: hundreds of photos, or a cloud provider, would freeze Waft.
      is Shared.Items -> io.execute {
        val files = shares.describeAll(shared.files)
        val unreadable = shared.refused + shared.files.size - files.length()
        nativeItemsShared(files.toString(), shared.text, shared.to, unreadable)
      }
      null -> {}
    }
  }

  @Command
  fun setShareTargets(invoke: Invoke) {
    shares.publish(invoke.getArgs().getJSONArray("targets"))
    invoke.resolve()
  }

  @Command
  fun usedShareTargets(invoke: Invoke) {
    val ids = invoke.getArgs().getJSONArray("ids")
    shares.used((0 until ids.length()).map(ids::getString))
    invoke.resolve()
  }

  @Command
  fun oldAccess(invoke: Invoke) {
    invoke.resolve(JSObject().put("uris", JSONArray(shares.oldAccess())))
  }

  @Command
  fun releaseAccess(invoke: Invoke) {
    val uris = invoke.getArgs().getJSONArray("uris")
    shares.releaseAccess((0 until uris.length()).map(uris::getString).toSet())
    invoke.resolve()
  }

  @Command
  fun pickFiles(invoke: Invoke) {
    val args = invoke.parseArgs(PickArgs::class.java)
    val intent = if (args.media) {
      ActivityResultContracts.PickMultipleVisualMedia()
        .createIntent(activity, PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
    } else {
      Intent(Intent.ACTION_OPEN_DOCUMENT)
        .addCategory(Intent.CATEGORY_OPENABLE)
        .setType("*/*")
        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
    }
    startActivityForResult(invoke, intent, "pickedFiles")
  }

  @ActivityCallback
  fun pickedFiles(invoke: Invoke, result: ActivityResult) {
    val data = result.data
    val uris = if (result.resultCode != Activity.RESULT_OK || data == null) {
      emptyList()
    } else {
      data.clipData?.let { clip -> (0 until clip.itemCount).map { clip.getItemAt(it).uri } }
        ?: listOfNotNull(data.data)
    }
    val items = shares.describeAll(uris)
    if (uris.isNotEmpty() && items.length() == 0) return invoke.reject(UNREADABLE)
    val response = JSObject()
    response.put("items", items)
    invoke.resolve(response)
  }

  @Command
  fun pickDirectory(invoke: Invoke) {
    startActivityForResult(invoke, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), "pickedDirectory")
  }

  @ActivityCallback
  fun pickedDirectory(invoke: Invoke, result: ActivityResult) {
    val uri = result.data?.data?.takeIf { result.resultCode == Activity.RESULT_OK }
    try {
      uri?.let {
        app.contentResolver.takePersistableUriPermission(
          it,
          Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
        )
      }
    } catch (e: SecurityException) {
      // A provider that won't grant lasting access: a later receive or send would fail.
      return invoke.reject("Waft can't keep access to that folder. Pick another one.")
    }
    val response = JSObject()
    response.put("uri", uri?.toString())
    invoke.resolve(response)
  }

  /** The files inside a picked folder, as SendItems ([ReceivedStorage.listTree]). */
  @Command
  fun listTree(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    try {
      val response = JSObject()
      response.put("items", storage.listTree(args.uri))
      invoke.resolve(response)
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not read ${args.uri}")
    }
  }

  /** The package that installed Waft (Play, Obtainium), for the updater; null when unknown. */
  @Command
  fun installer(invoke: Invoke) {
    val installer = try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
        app.packageManager.getInstallSourceInfo(app.packageName).installingPackageName
      else @Suppress("DEPRECATION") app.packageManager.getInstallerPackageName(app.packageName)
    } catch (e: Exception) {
      null
    }
    invoke.resolve(JSObject().put("installer", installer ?: JSONObject.NULL))
  }

  /**
   * Installs a downloaded, checked update APK (`SelfUpdate`). Without the
   * permission to install apps, opens its setting first and goes on when the
   * user comes back. Resolves once Android answers, never rejects.
   */
  @Command
  fun installApk(invoke: Invoke) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !app.packageManager.canRequestPackageInstalls()) {
      val setting = Intent(
        android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
        Uri.parse("package:${app.packageName}"),
      )
      startActivityForResult(invoke, setting, "installPermission")
      return
    }
    installChecked(invoke)
  }

  @ActivityCallback
  fun installPermission(invoke: Invoke, result: ActivityResult) {
    // The setting answers RESULT_CANCELED either way: ask the permission itself.
    val allowed = Build.VERSION.SDK_INT < Build.VERSION_CODES.O || app.packageManager.canRequestPackageInstalls()
    if (!allowed) return invoke.resolve(SelfUpdate.answer("denied"))
    installChecked(invoke)
  }

  private fun installChecked(invoke: Invoke) {
    val args = invoke.parseArgs(InstallApkArgs::class.java)
    io.execute { SelfUpdate.install(app, File(args.path), invoke) }
  }

  /** Hands a link to another app through Android's share sheet. */
  @Command
  fun shareText(invoke: Invoke) {
    val args = invoke.parseArgs(ShareTextArgs::class.java)
    val send = Intent(Intent.ACTION_SEND)
      .setType("text/plain")
      .putExtra(Intent.EXTRA_TEXT, args.text)
    activity.startActivity(Intent.createChooser(send, null))
    invoke.resolve()
  }

  /** Opens a content URI to send; Rust takes ownership of the descriptor. */
  @Command
  fun openFile(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    try {
      val pfd = app.contentResolver.openFileDescriptor(Uri.parse(args.uri), "r")
        ?: error("could not open ${args.uri}")
      val response = JSObject()
      response.put("fd", pfd.detachFd())
      invoke.resolve(response)
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not open ${args.uri}")
    }
  }

  @Command
  fun openReceived(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    try {
      storage.open(activity, args.uri)
      invoke.resolve()
    } catch (e: Exception) {
      invoke.reject(e.message ?: "could not open ${args.uri}")
    }
  }

  /** An unfinished received file and a descriptor to write it ([ReceivedStorage.create]). */
  @Command
  fun createReceived(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute {
      try {
        invoke.resolve(storage.create(args))
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not save ${args.name}")
      }
    }
  }

  /** Whether a received file named `name` is already there ([ReceivedStorage.received]). */
  @Command
  fun receivedExists(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute {
      try {
        val response = JSObject()
        response.put("exists", storage.received(args) != null)
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not look for ${args.name}")
      }
    }
  }

  /** The received file named `name`, opened for reading ([ReceivedStorage.read]). */
  @Command
  fun readReceived(invoke: Invoke) {
    val args = invoke.parseArgs(CreateArgs::class.java)
    io.execute { invoke.resolve(storage.read(args)) }
  }

  /** Publishes a written file under its real name, or deletes an unfinished one. */
  @Command
  fun finishReceived(invoke: Invoke) {
    val args = invoke.parseArgs(FinishArgs::class.java)
    io.execute {
      try {
        val response = JSObject()
        response.put("uri", storage.finish(args).toString())
        invoke.resolve(response)
      } catch (e: Exception) {
        invoke.reject(e.message ?: "could not save ${args.name}")
      }
    }
  }

  /** The name Settings shows (`device_name`, else the model) and whether this is a tablet. */
  @Command
  fun deviceInfo(invoke: Invoke) {
    val named = try {
      android.provider.Settings.Global.getString(app.contentResolver, "device_name")
    } catch (e: Exception) {
      null
    }
    val response = JSObject()
    response.put("name", if (named.isNullOrBlank()) Build.MODEL else named)
    response.put("tablet", activity.resources.configuration.smallestScreenWidthDp >= 600)
    invoke.resolve(response)
  }

  /** Whether the local network permission was granted when last checked. */
  private var localNetwork = false

  private fun granted(permission: String) =
    ContextCompat.checkSelfPermission(app, permission) == PackageManager.PERMISSION_GRANTED

  /**
   * Notifications, and the local network (Android 16+), which Waft needs to
   * reach devices on the same Wi-Fi: Nearby, LocalSend and direct LAN
   * transfers. Without it sends still work, through the relay. Each is
   * "granted", "ask" (the system dialog can still show) or "blocked" (only
   * Android's settings can turn it on). The setup sheet asks, not app launch.
   */
  private fun permissionStates() = JSObject().apply {
    put("notifications", notificationAccess())
    if (Build.VERSION.SDK_INT >= 36) put("localNetwork", access("localNetwork"))
    put("bluetooth", if (BluetoothLink.supported(app)) access(bluetoothAlias) else "unsupported")
    put("pushWake", Push.available(app))
  }

  private fun access(alias: String) = when (getPermissionState(alias)) {
    PermissionState.GRANTED -> "granted"
    PermissionState.PROMPT, PermissionState.PROMPT_WITH_RATIONALE -> "ask"
    else -> "blocked"
  }

  /** Also "blocked" when the permission is granted but notifications are off in settings. */
  private fun notificationAccess(): String {
    val runtime = if (Build.VERSION.SDK_INT >= 33) access("notifications") else null
    return notificationAccess(PhoneNotifications.allowed(app), runtime)
  }

  @Command
  fun permissions(invoke: Invoke) = invoke.resolve(permissionStates())

  /** Shows the system dialog, or Android's settings page once the dialog can't show. */
  @Command
  fun askPermission(invoke: Invoke) {
    val permission = invoke.parseArgs(PermissionArgs::class.java).permission
    if (permission == "bluetooth" && !BluetoothLink.supported(app)) return invoke.resolve(permissionStates())
    val alias = if (permission == "bluetooth") bluetoothAlias else permission
    val state = if (alias == "notifications") notificationAccess() else access(alias)
    if (permission == "bluetooth" && state != "blocked") {
      if (state == "ask") return requestPermissionForAlias(alias, invoke, "bluetoothAnswered")
      return bluetoothAnswered(invoke)
    }
    when (state) {
      "ask" -> requestPermissionForAlias(alias, invoke, "permissionAnswered")
      "blocked" -> {
        openPermissionSettings(alias)
        invoke.resolve(permissionStates())
      }
      else -> invoke.resolve(permissionStates())
    }
  }

  @PermissionCallback
  private fun permissionAnswered(invoke: Invoke) = invoke.resolve(permissionStates())

  /** Allowed, but Bluetooth itself may be off: Android offers to turn it on. */
  @PermissionCallback
  private fun bluetoothAnswered(invoke: Invoke) {
    if (access(bluetoothAlias) == "granted") BluetoothLink.permissionGranted(activity)
    invoke.resolve(permissionStates())
  }

  private fun openPermissionSettings(alias: String) {
    val intent = if (alias == "notifications" && Build.VERSION.SDK_INT >= 26) {
      Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, app.packageName)
    } else {
      // The local network has no page of its own: the app's page lists its permissions.
      Intent(
        android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
        Uri.fromParts("package", app.packageName, null),
      )
    }
    activity.startActivity(intent)
  }

  /** Android 12+ has Bluetooth's own permissions; older ones ask for location. */
  private val bluetoothAlias get() = if (Build.VERSION.SDK_INT >= 31) "bluetooth" else "location"

  private fun bytes(text: String) = Base64.decode(text, Base64.NO_WRAP)

  private fun text(bytes: ByteArray) = Base64.encodeToString(bytes, Base64.NO_WRAP)

  /** Shows this phone over Bluetooth and looks for others ([BluetoothLink]), or stops. */
  @Command
  fun setBluetoothVisible(invoke: Invoke) {
    val args = invoke.parseArgs(BluetoothVisibleArgs::class.java)
    BluetoothLink.setVisible(args.visible, args.hint?.let(::bytes))
    invoke.resolve()
  }

  /** Sends a request to a phone heard over Bluetooth; resolves its answer. */
  @Command
  fun callBluetooth(invoke: Invoke) {
    val args = invoke.parseArgs(BluetoothCallArgs::class.java)
    BluetoothLink.call(
      args.id, args.peer, bytes(args.request),
      answered = { invoke.resolve(JSObject().put("answer", text(it))) },
      failed = { invoke.reject(it) },
    )
  }

  @Command
  fun hangUpBluetooth(invoke: Invoke) {
    BluetoothLink.hangUp(invoke.parseArgs(BluetoothAnswerArgs::class.java).id)
    invoke.resolve()
  }

  /** Answers a phone's call; without an answer, hangs up. */
  @Command
  fun answerBluetooth(invoke: Invoke) {
    val args = invoke.parseArgs(BluetoothAnswerArgs::class.java)
    BluetoothLink.answer(args.id, args.answer?.let(::bytes))
    invoke.resolve()
  }

  private val hotspotAlias = offlineWifiPermission(Build.VERSION.SDK_INT)

  /** Returning from Send must still show Stop, without starting a new group. */
  @Command
  fun currentHotspot(invoke: Invoke) {
    val running = hotspot.running
    if (running == null) invoke.resolve() else invoke.resolve(running)
  }

  /** The QR sheet and a send share the radios, but only their owner may
   * obtain credentials or stop a network. A permission prompt may outlive
   * the command that showed it. */
  @Command
  fun startHotspot(invoke: Invoke) {
    if (Build.VERSION.SDK_INT < 26) return invoke.reject("This needs Android 8 or later.")
    hotspot.running?.let { return invoke.resolve(it) }
    requestWifi(invoke)
  }

  @Command
  fun hostWifi(invoke: Invoke) = requestWifi(invoke)

  @Command
  fun joinWifi(invoke: Invoke) = requestWifi(invoke)

  private fun requestWifi(invoke: Invoke) {
    if (invoke.command != "startHotspot" && Build.VERSION.SDK_INT < 29) {
      return invoke.reject("This needs Android 10 or later.")
    }
    if (wifiPermission != null || usingWifi) {
      return invoke.reject("Another Wi-Fi connection is in use.")
    }
    when (access(hotspotAlias)) {
      "granted" -> openWifi(invoke)
      "ask" -> {
        wifiPermission = invoke
        requestPermissionForAlias(hotspotAlias, invoke, "wifiAnswered")
      }
      else -> {
        if (invoke.command == "startHotspot") openPermissionSettings(hotspotAlias)
        invoke.reject(HOTSPOT_PERMISSION)
      }
    }
  }

  @PermissionCallback
  private fun wifiAnswered(invoke: Invoke) {
    if (wifiPermission !== invoke) return
    wifiPermission = null
    if (access(hotspotAlias) == "granted") openWifi(invoke) else invoke.reject(HOTSPOT_PERMISSION)
  }

  private fun cancelWifiPermission(command: String? = null) {
    val pending = wifiPermission ?: return
    if (command != null && pending.command != command) return
    wifiPermission = null
    pending.reject("Wi-Fi request cancelled.")
  }

  private fun openWifi(invoke: Invoke) {
    // A previous QR join may still be using a Wi-Fi without internet.
    // Only give up the binding Waft itself made for that network.
    NetworkWatch.releaseLocalWifi()
    if (invoke.command == "joinWifi") {
      if (Build.VERSION.SDK_INT >= 29) join?.start(invoke) else invoke.reject("This needs Android 10 or later.")
      return
    }
    val transfer = invoke.command == "hostWifi"
    hotspot.start(
      forceDirect = BuildConfig.DEBUG && activity.intent.getBooleanExtra("waftForceWifiDirect", false),
      transfer = transfer,
      started = { invoke.resolve(it) },
      failed = { invoke.reject(it) },
    )
  }

  @Command
  fun stopHosting(invoke: Invoke) {
    cancelWifiPermission("hostWifi")
    hotspot.stop(transfer = true)
    networkChanged()
    invoke.resolve()
  }

  @Command
  fun leaveWifi(invoke: Invoke) {
    cancelWifiPermission("joinWifi")
    join?.leave()
    networkChanged()
    invoke.resolve()
  }

  @Command
  fun stopHotspot(invoke: Invoke) {
    cancelWifiPermission("startHotspot")
    if (hotspot.stop(transfer = false)) networkChanged()
    invoke.resolve()
  }

  /** Android 12's wallpaper or picker colour, without reading the wallpaper. */
  @Command
  fun deviceAccent(invoke: Invoke) {
    val rgb = if (Build.VERSION.SDK_INT >= 31) {
      runCatching {
        val color = activity.getColor(android.R.color.system_accent1_500)
        JSONArray().put(Color.red(color)).put(Color.green(color)).put(Color.blue(color))
      }.getOrNull()
    } else null
    invoke.resolve(JSObject().put("rgb", rgb ?: JSONObject.NULL))
  }

  /** The app's theme setting: "light", "dark" or "system". */
  private var theme = "system"

  /** Dark icons on a light app, light ones on a dark app, in the system bars. */
  @Command
  fun setTheme(invoke: Invoke) {
    theme = invoke.parseArgs(ThemeArgs::class.java).theme
    applyTheme()
    invoke.resolve()
  }

  private fun applyTheme() {
    val dark = when (theme) {
      "dark" -> true
      "light" -> false
      else -> (activity.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
        Configuration.UI_MODE_NIGHT_YES
    }
    handler.post {
      if (activity.isDestroyed) return@post
      WindowCompat.getInsetsController(activity.window, activity.window.decorView).apply {
        isAppearanceLightStatusBars = !dark
        isAppearanceLightNavigationBars = !dark
      }
    }
  }

  /** This phone's push ID (ADR 0016), or null without Google Play Services. */
  @Command
  fun pushId(invoke: Invoke) {
    invoke.resolve(JSObject().put("id", Push.id(app) ?: JSONObject.NULL))
  }

  /** Wake by push turned on or off: registers or unregisters the push ID. */
  @Command
  fun setPush(invoke: Invoke) {
    val args = invoke.parseArgs(PushArgs::class.java)
    Push.setEnabled(app, args.enabled, args.notifications)
    invoke.resolve()
  }

  @Command
  fun setBackgroundService(invoke: Invoke) {
    val args = invoke.parseArgs(ActiveArgs::class.java)
    PresenceService.remember(app, args.steady)
    try {
      PresenceService.set(app, args.active, args.transfer)
      invoke.resolve()
    } catch (e: Exception) {
      // Android 12+ refuses to start one from the background: the shell asks again on resume.
      invoke.reject(e.message ?: "background service refused")
    }
  }

  @Command
  fun setTransferProgress(invoke: Invoke) {
    val args = invoke.parseArgs(ProgressArgs::class.java)
    // On the main thread, like the service's own start, so the two can't interleave.
    handler.post { PresenceService.showProgress(app, args) }
    invoke.resolve()
  }

  @Command
  fun updateNotification(invoke: Invoke) {
    val note = invoke.parseArgs(Notice::class.java)
    try {
      PhoneNotifications.update(app, note)
      invoke.resolve()
    } catch (e: SecurityException) {
      invoke.reject(e.message ?: "Notification permission changed")
    }
  }

  override fun onPause(activity: AppCompatActivity) {
    super.onPause(activity)
    nativeForeground(false)
    holdMulticast(false)
  }

  /** The system's dark mode flipped while the app was open. */
  override fun onConfigurationChanged(newConfig: Configuration) = applyTheme()

  override fun onResume(activity: AppCompatActivity) {
    super.onResume(activity)
    this.activity = activity
    nativeForeground(true)
    holdMulticast(true)
    Push.sync(app)
    // Just allowed (the dialog pauses the app): reach the LAN and Nearby now.
    if (!localNetwork && granted(LOCAL_NETWORK)) {
      localNetwork = true
      networkChanged()
    }
    // The system theme may have flipped while away ("system" follows it).
    applyTheme()
  }

  companion object {
    /** Android 16+'s runtime permission for the local network. */
    const val LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"

    const val HOTSPOT_PERMISSION = "Allow Waft to find nearby devices, then try again."

    const val UNREADABLE = "Waft can't read those files. Try sharing them again."

    /**
     * File work off the main thread, a few at a time: a big folder receive
     * asks for thousands of files, and a thread each would exhaust memory.
     * Shared by every plugin instance; the process outlives each Activity.
     */
    val io: java.util.concurrent.ExecutorService = java.util.concurrent.Executors.newFixedThreadPool(4)
  }
}

internal fun offlineWifiPermission(api: Int) = when {
  api >= 37 -> "offlineWifi"
  api >= 33 -> "nearbyWifi"
  else -> "location"
}

/** A VPN or an administrator can forbid selecting another network. */
internal fun ConnectivityManager.bindForWaft(network: Network?): Boolean =
  try {
    bindProcessToNetwork(network)
  } catch (_: SecurityException) {
    false
  }

/**
 * Network changes for the life of the process, not of the Activity: the core
 * outlives the Activity once Waft is swiped from Recents, and still needs to
 * hear of Wi-Fi and mobile data switches (#489). Registered once with the
 * application context; reports through the newest plugin instance, whose
 * native calls don't depend on its Activity.
 */
internal object NetworkWatch {
  private val handler = Handler(Looper.getMainLooper())
  @Volatile private var plugin: WaftPlugin? = null
  private var registered = false
  private lateinit var cm: ConnectivityManager
  private var open = false
  private var local: Network? = null
  private val notify = Runnable {
    if (open) selectWifi()
    plugin?.notifyNetworkNow()
  }

  /** The camera may have joined the network before Waft opens. A process
   * binding only affects sockets opened afterwards. */
  fun beforeSockets(context: android.content.Context) {
    cm = context.getSystemService(ConnectivityManager::class.java)
    open = true
    selectWifi()
  }

  fun closed() {
    open = false
    releaseLocalWifi()
  }

  fun releaseLocalWifi() {
    if (unbind()) changed()
  }

  private fun unbind(): Boolean {
    val ours = local ?: return false
    local = null
    return cm.boundNetworkForProcess == ours && cm.bindForWaft(null)
  }

  /** After a Wi-Fi QR join, Android can leave mobile data as the default.
   * Use the local Wi-Fi only inside Waft, until it goes away, gets internet
   * or Android picks a different route. Leave VPNs and other bindings alone. */
  private fun selectWifi() {
    // Don't rebind to the old route while Android is showing the chooser.
    if (plugin?.usingWifi == true) return
    val bound = cm.boundNetworkForProcess
    if (bound != null && bound != local) return
    val active = cm.getNetworkCapabilities(cm.activeNetwork)
    val networks = cm.allNetworks.mapNotNull { n -> cm.getNetworkCapabilities(n)?.let { n to it } }
    val cellular = active?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true
    val vpn = networks.any { it.second.hasTransport(NetworkCapabilities.TRANSPORT_VPN) }
    val wifi = if (!cellular || vpn) null else networks.singleOrNull { (network, caps) ->
      // A user-joined Wi-Fi requests internet even when it cannot provide it.
      caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
        caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) &&
        !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) &&
        !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL) &&
        cm.getLinkProperties(network)?.routes.orEmpty().any {
          it.isDefaultRoute && it.gateway?.isSiteLocalAddress == true
        }
    }?.first
    if (wifi == bound) return
    unbind()
    if (wifi != null && cm.bindForWaft(wifi)) local = wifi
  }

  @Synchronized
  fun start(latest: WaftPlugin) {
    plugin = latest
    if (registered) return
    val callback = object : ConnectivityManager.NetworkCallback() {
      override fun onAvailable(network: Network) = changed()
      override fun onLost(network: Network) = changed()
      override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = changed()
    }
    cm.registerDefaultNetworkCallback(callback)
    // The default network need not change when Wi-Fi comes or goes. Ignore
    // signal-strength updates: restarting discovery on every one loses peers.
    val wifi = NetworkRequest.Builder()
      .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
      .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
      .build()
    cm.registerNetworkCallback(wifi, object : ConnectivityManager.NetworkCallback() {
      override fun onLost(network: Network) = changed()
      override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
        // Set the route before iroh observes the new interface.
        handler.post {
          if (open) selectWifi()
          changed()
        }
      }
      override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
        if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) ||
          caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL)) {
          handler.post { if (network == local) changed() }
        }
      }
    })
    registered = true
  }

  /** A Wi-Fi hand-over fires several callbacks; report once, 500 ms after the last. */
  fun changed() {
    handler.removeCallbacks(notify)
    handler.postDelayed(notify, 500)
  }
}
