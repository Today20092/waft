import Tauri
import UserNotifications

@_silgen_name("waft_ios_notification")
private func tapped(_ action: UnsafePointer<CChar>)

private struct Notice: Decodable {
  struct Button: Decodable {
    let id: String
    let title: String
  }
  let tag: String
  let clear: Bool
  let remove: Bool
  let question: Bool
  let title: String
  let body: String
  let tap: String
  let actions: [Button]
}

/// A category describes the buttons, never a transfer. The notification
/// delivered by iOS carries its own answers even after a cold start.
final class PhoneNotifications: NSObject, UNUserNotificationCenterDelegate {
  private let center = UNUserNotificationCenter.current()

  func start() {
    center.delegate = self
    center.getDeliveredNotifications { [center] notes in
      let stale = notes.map { $0.request }.filter { $0.content.userInfo["question"] as? Bool == true }
      center.removeDeliveredNotifications(withIdentifiers: stale.map { $0.identifier })
    }
  }

  func update(_ invoke: Invoke) throws {
    let note = try invoke.parseArgs(Notice.self)
    if note.clear {
      center.removeAllPendingNotificationRequests()
      center.removeAllDeliveredNotifications()
      invoke.resolve()
      return
    }
    if note.remove {
      center.removePendingNotificationRequests(withIdentifiers: [note.tag])
      center.removeDeliveredNotifications(withIdentifiers: [note.tag])
      invoke.resolve()
      return
    }
    let content = UNMutableNotificationContent()
    content.title = note.title
    content.body = note.body
    content.sound = .default
    content.userInfo = ["tap": note.tap, "question": note.question]
    var actions: [UNNotificationAction] = []
    for (index, button) in note.actions.enumerated() {
      let key = "button.\(index)"
      content.userInfo[key] = button.id
      var options: UNNotificationActionOptions = [.foreground, .authenticationRequired]
      if button.id.hasPrefix("decline:") { options.insert(.destructive) }
      actions.append(UNNotificationAction(identifier: key, title: button.title, options: options))
    }
    let post = { [center] in
      let request = UNNotificationRequest(identifier: note.tag, content: content, trigger: nil)
      center.add(request) { error in
        if let error = error { invoke.reject(error.localizedDescription) }
        else { invoke.resolve() }
      }
    }
    if actions.isEmpty { post(); return }
    let category = UNNotificationCategory(
      identifier: "waft." + actions.map { $0.title }.joined(separator: "|"),
      actions: actions, intentIdentifiers: [], options: [])
    content.categoryIdentifier = category.identifier
    center.getNotificationCategories { [center] registered in
      // Preserve categories of older notifications across restarts.
      center.setNotificationCategories(registered.union([category]))
      post()
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler done: @escaping () -> Void
  ) {
    defer { done() }
    let key = response.actionIdentifier == UNNotificationDefaultActionIdentifier
      ? "tap" : response.actionIdentifier
    if let action = response.notification.request.content.userInfo[key] as? String, !action.isEmpty {
      action.withCString { tapped($0) }
    }
  }
}
