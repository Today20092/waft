// The iOS half of the shell, like WaftPlugin.kt on Android. src/ios.rs
// registers it and calls its commands; it reports back through the
// `waft_ios_*` functions that ios.rs exports.

import Network
import Tauri
import UIKit
import UniformTypeIdentifiers
import UserNotifications
import WebKit

@_silgen_name("waft_ios_foreground")
func waftForeground(_ active: Bool)

@_silgen_name("waft_ios_network_changed")
func waftNetworkChanged()

class ThemeArgs: Decodable {
  let theme: String
}

class KeepArgs: Decodable {
  let keep: [String]
}

class ActiveArgs: Decodable {
  let active: Bool
  let transfer: Bool
}

class WaftPlugin: Plugin, UIDocumentPickerDelegate {
  private let notices = PhoneNotifications()

  @objc public func updateNotification(_ invoke: Invoke) throws {
    try notices.update(invoke)
  }

  private var theme = "system"
  private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
  // What Rust last asked for: a transfer runs, so keep a background task.
  private var transferRunning = false
  private var pendingFolder: Invoke?
  // Read in load (on the main thread). Commands run on Tauri's IPC queue while
  // app setup holds the main thread waiting for them, so they never wait on it.
  private var deviceName = "iPhone"
  private var tablet = false
  // Like WaftPlugin.kt's connectivity callback: tells the core when the
  // network path changes (Wi-Fi to cellular, a VPN), debounced by a second.
  private let pathMonitor = NWPathMonitor()
  private var pathChange: DispatchWorkItem?

  override func load(webview: WKWebView) {
    notices.start()
    deviceName = UIDevice.current.name
    tablet = UIDevice.current.userInterfaceIdiom == .pad
    // Edge to edge: the page pads itself with env(safe-area-inset-*)
    // (RootLayout). WKWebView's own insets would leave a white strip under the tab bar.
    webview.scrollView.contentInsetAdjustmentBehavior = .never
    let center = NotificationCenter.default
    center.addObserver(
      forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
    ) { [weak self] _ in
      waftForeground(true)
      self?.beginBackgroundTask()
    }
    center.addObserver(
      forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
    ) { _ in waftForeground(false) }
    waftForeground(UIApplication.shared.applicationState == .active)
    var first = true
    pathMonitor.pathUpdateHandler = { [weak self] _ in
      // The first update is the path at start, not a change.
      if first { first = false; return }
      DispatchQueue.main.async {
        self?.pathChange?.cancel()
        let change = DispatchWorkItem { waftNetworkChanged() }
        self?.pathChange = change
        DispatchQueue.main.asyncAfter(deadline: .now() + 1, execute: change)
      }
    }
    pathMonitor.start(queue: DispatchQueue(label: "app.usewaft.network"))
    // The first-run sheet (SetupSheet) asks for notifications through
    // askPermission. The local network prompt comes on its own the first
    // time Nearby looks for devices; iOS offers no way to read or ask for it.
  }

  /// Whether Waft may notify: "granted", "ask" (iOS can still show its
  /// prompt) or "blocked" (only Settings can turn it on). The local network
  /// is left out: iOS can't report it.
  @objc public func permissions(_ invoke: Invoke) {
    notificationAccess { invoke.resolve(["notifications": $0]) }
  }

  /// iOS's prompt while it can still show, else Waft's page in Settings.
  @objc public func askPermission(_ invoke: Invoke) {
    notificationAccess { access in
      switch access {
      case "ask":
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) {
          _, _ in self.notificationAccess { invoke.resolve(["notifications": $0]) }
        }
      case "blocked":
        DispatchQueue.main.async {
          if let url = URL(string: UIApplication.openSettingsURLString) {
            UIApplication.shared.open(url)
          }
        }
        invoke.resolve(["notifications": access])
      default:
        invoke.resolve(["notifications": access])
      }
    }
  }

  private func notificationAccess(_ done: @escaping (String) -> Void) {
    UNUserNotificationCenter.current().getNotificationSettings { settings in
      switch settings.authorizationStatus {
      case .notDetermined: done("ask")
      case .denied: done("blocked")
      default: done("granted")
      }
    }
  }

  /// The device's name and whether it is an iPad. iOS 16 and later answer
  /// "iPhone" or "iPad" unless Apple grants the user-assigned name entitlement.
  @objc public func deviceInfo(_ invoke: Invoke) {
    invoke.resolve(["name": deviceName, "tablet": tablet])
  }

  /// Light or dark status bar and system controls, to match the app's theme.
  @objc public func setTheme(_ invoke: Invoke) throws {
    theme = try invoke.parseArgs(ThemeArgs.self).theme
    DispatchQueue.main.async { self.applyTheme() }
    invoke.resolve()
  }

  private func applyTheme() {
    let style: UIUserInterfaceStyle =
      theme == "dark" ? .dark : theme == "light" ? .light : .unspecified
    for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
      scene.windows.forEach { $0.overrideUserInterfaceStyle = style }
    }
  }

  /// iOS has no foreground service. While a transfer runs, a background task
  /// asks iOS for a little time (about 30 seconds) to finish it once the
  /// person leaves the app. `active` (staying reachable) has no iOS equivalent.
  @objc public func setBackgroundService(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ActiveArgs.self)
    DispatchQueue.main.async {
      self.transferRunning = args.transfer
      if args.transfer {
        self.beginBackgroundTask()
      } else {
        self.endBackgroundTask()
      }
    }
    invoke.resolve()
  }

  /// Also called on coming back on screen: a task iOS expired while the
  /// transfer ran on is asked for again, for the next time the person leaves.
  private func beginBackgroundTask() {
    guard transferRunning, backgroundTask == .invalid else { return }
    backgroundTask = UIApplication.shared.beginBackgroundTask(
      withName: "Waft transfer"
    ) { [weak self] in
      // backgroundTask is only touched on the main queue.
      DispatchQueue.main.async { self?.endBackgroundTask() }
    }
  }

  private func endBackgroundTask() {
    guard backgroundTask != .invalid else { return }
    UIApplication.shared.endBackgroundTask(backgroundTask)
    backgroundTask = .invalid
  }

  /// A folder to send. The picker grants access only while the app holds the
  /// URL, so the folder is copied into Caches, where the core and a later
  /// Outbox retry can read it. The path is nil when the person cancels.
  @objc public func pickFolder(_ invoke: Invoke) {
    DispatchQueue.main.async {
      guard let screen = self.manager.viewController else {
        invoke.reject("No screen to show the folder picker on")
        return
      }
      // One picker at a time: an earlier ask still waiting is answered, not left hanging.
      self.pendingFolder?.reject("Another folder picker opened")
      self.pendingFolder = invoke
      let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder])
      picker.delegate = self
      // A screen shows one picker: the earlier one goes first.
      if let open = screen.presentedViewController as? UIDocumentPickerViewController {
        open.dismiss(animated: false) { screen.present(picker, animated: true) }
      } else {
        screen.present(picker, animated: true)
      }
    }
  }

  private static var pickedRoot: URL {
    FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("picked", isDirectory: true)
  }

  /// Deletes the folder copies under Caches/picked that no path in `keep`
  /// (the Outbox's items) lies inside. Called once the core starts, before
  /// anything new is picked; runs off the main queue, which setup holds.
  @objc public func clearPicked(_ invoke: Invoke) throws {
    let keep = try invoke.parseArgs(KeepArgs.self).keep
    DispatchQueue.global(qos: .utility).async {
      // By the copy's <UUID> folder, so /var and /private/var spellings agree.
      let kept = Set(keep.compactMap { path -> String? in
        let parts = path.split(separator: "/")
        guard let at = parts.lastIndex(of: "picked"), at + 1 < parts.count else { return nil }
        return String(parts[at + 1])
      })
      let files = FileManager.default
      let copies = (try? files.contentsOfDirectory(
        at: WaftPlugin.pickedRoot, includingPropertiesForKeys: nil)) ?? []
      var cleared = 0
      for copy in copies where !kept.contains(copy.lastPathComponent) {
        if (try? files.removeItem(at: copy)) != nil { cleared += 1 }
      }
      invoke.resolve(["cleared": cleared])
    }
  }

  func documentPicker(
    _ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]
  ) {
    guard let invoke = pendingFolder else { return }
    pendingFolder = nil
    guard let url = urls.first else {
      invoke.resolve(["path": nil])
      return
    }
    DispatchQueue.global(qos: .userInitiated).async {
      let scoped = url.startAccessingSecurityScopedResource()
      defer { if scoped { url.stopAccessingSecurityScopedResource() } }
      do {
        let files = FileManager.default
        let folder = WaftPlugin.pickedRoot
          .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        let copy = folder.appendingPathComponent(url.lastPathComponent, isDirectory: true)
        try files.copyItem(at: url, to: copy)
        invoke.resolve(["path": copy.path])
      } catch {
        invoke.reject(error.localizedDescription)
      }
    }
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    pendingFolder?.resolve(["path": nil])
    pendingFolder = nil
  }
}

@_cdecl("init_plugin_waft")
func initPlugin() -> Plugin {
  return WaftPlugin()
}
