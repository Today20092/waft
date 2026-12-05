// The iOS half of the shell, like WaftPlugin.kt on Android. src/ios.rs
// registers it and calls its commands; it reports back through the
// `waft_ios_*` functions that ios.rs exports.

import Tauri
import UIKit
import UniformTypeIdentifiers
import UserNotifications
import WebKit

@_silgen_name("waft_ios_foreground")
func waftForeground(_ active: Bool)

class ThemeArgs: Decodable {
  let theme: String
}

class ActiveArgs: Decodable {
  let active: Bool
  let transfer: Bool
}

class WaftPlugin: Plugin, UIDocumentPickerDelegate {
  private var theme = "system"
  private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
  private var pendingFolder: Invoke?
  // Read in load (on the main thread). Commands run on Tauri's IPC queue while
  // app setup holds the main thread waiting for them, so they never wait on it.
  private var deviceName = "iPhone"
  private var tablet = false

  override func load(webview: WKWebView) {
    deviceName = UIDevice.current.name
    tablet = UIDevice.current.userInterfaceIdiom == .pad
    // Edge to edge: the page pads itself with env(safe-area-inset-*)
    // (RootLayout). WKWebView's own insets would leave a white strip under the tab bar.
    webview.scrollView.contentInsetAdjustmentBehavior = .never
    let center = NotificationCenter.default
    center.addObserver(
      forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
    ) { _ in waftForeground(true) }
    // When a waft:// link launches the app, WebKit draws its first frame and
    // then nothing more until something redraws the window, so the link's
    // sheet never shows. Moving the web view back into its window once it is
    // active makes WebKit check again that it is on screen.
    var nudge: NSObjectProtocol?
    nudge = center.addObserver(
      forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
    ) { [weak webview] _ in
      if let nudge { center.removeObserver(nudge) }
      guard let webview, let parent = webview.superview,
        let index = parent.subviews.firstIndex(of: webview)
      else { return }
      webview.removeFromSuperview()
      parent.insertSubview(webview, at: index)
    }
    center.addObserver(
      forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
    ) { _ in waftForeground(false) }
    waftForeground(UIApplication.shared.applicationState == .active)
    // Asked once at first launch, as WaftPlugin.kt does on Android; iOS shows
    // the prompt only while the answer is undecided. The local network prompt
    // comes on its own the first time Nearby looks for devices.
    UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) {
      _, _ in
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
      if args.transfer {
        if self.backgroundTask == .invalid {
          self.backgroundTask = UIApplication.shared.beginBackgroundTask(
            withName: "Waft transfer"
          ) { self.endBackgroundTask() }
        }
      } else {
        self.endBackgroundTask()
      }
    }
    invoke.resolve()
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
      self.pendingFolder = invoke
      let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder])
      picker.delegate = self
      self.manager.viewController?.present(picker, animated: true)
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
        let folder = files.urls(for: .cachesDirectory, in: .userDomainMask)[0]
          .appendingPathComponent("picked", isDirectory: true)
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
