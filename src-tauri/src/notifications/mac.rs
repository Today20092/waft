//! Notifications through macOS's own service, as the iPhone app does it
//! (`ios/Sources/PhoneNotifications.swift`). `tauri-plugin-notification` posts
//! them through the older `NSUserNotification`, and macOS drops those of an app
//! that also uses this service, which `permissions` needs to ask for access.
//! The buttons and the tap carry their answers on the notification itself, so
//! one from before a restart still works.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use tauri::AppHandle;
use waft_core::Core;

use super::mobile::Notice;
use super::{dispatch, tap_of};
use crate::permissions::Access;
use crate::permissions::macos::{ANSWER_WAIT, notifications as access};

/// Marks a notification that asks something, which can't outlive its question.
const QUESTION: &str = "question";
/// What a click on the notification itself does.
const TAP: &str = "tap";

struct Answers {
    app: AppHandle,
    core: Arc<OnceLock<Arc<Core>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing rules, and this doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Answers]
    struct Delegate;

    // SAFETY: NSObject implements it.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures are the protocol's, and each calls its handler once.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// The core decides what to show while Waft is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _note: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,
            ));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let pressed = response.actionIdentifier();
            // SAFETY: a constant the framework defines.
            let key = if *pressed == *unsafe { UNNotificationDefaultActionIdentifier } {
                NSString::from_str(TAP)
            } else {
                pressed
            };
            let info = response.notification().request().content().userInfo();
            let action = (info.objectForKey(&key)).and_then(|a| a.downcast::<NSString>().ok());
            if let Some(action) = action {
                let Answers { app, core } = self.ivars();
                dispatch(app, core.get(), tap_of(&action.to_string()));
            }
            done.call(());
        }
    }
);

/// Answers clicks from now on. Call before the app finishes starting, or the
/// click that started it is lost.
pub fn listen(app: AppHandle, core: Arc<OnceLock<Arc<Core>>>) {
    let delegate = Delegate::alloc().set_ivars(Answers { app, core });
    // SAFETY: NSObject's plain `init`.
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center keeps no reference of its own, and needs it until Waft quits.
    std::mem::forget(delegate);

    // The questions of the last run were closed with it.
    let block = RcBlock::new(|notes: std::ptr::NonNull<NSArray<UNNotification>>| {
        // SAFETY: macOS passes a live array for the call.
        let stale: Vec<_> = (unsafe { notes.as_ref() }.iter())
            .map(|note| note.request())
            .filter(|request| {
                let key = NSString::from_str(QUESTION);
                request.content().userInfo().objectForKey(&key).is_some()
            })
            .map(|request| request.identifier())
            .collect();
        UNUserNotificationCenter::currentNotificationCenter()
            .removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&stale));
    });
    center.getDeliveredNotificationsWithCompletionHandler(&block);
}

/// Shows or takes away one notification. Waits for macOS, so not for the main
/// thread or a core task.
pub fn show(note: Notice) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    if note.clear {
        center.removeAllPendingNotificationRequests();
        center.removeAllDeliveredNotifications();
        return;
    }
    settle(&note.tag);
    let tag = NSString::from_str(&note.tag);
    if note.remove {
        let tags = NSArray::from_retained_slice(&[tag]);
        center.removePendingNotificationRequestsWithIdentifiers(&tags);
        center.removeDeliveredNotificationsWithIdentifiers(&tags);
        return;
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&note.title));
    content.setBody(&NSString::from_str(&note.body));
    let mut info = vec![(TAP.to_owned(), note.tap)];
    if note.question {
        info.push((QUESTION.into(), String::new()));
    }
    let mut actions = Vec::new();
    for (index, button) in note.actions.into_iter().enumerate() {
        let key = format!("button.{index}");
        let options = match button.id.split(':').next() {
            Some("decline") => UNNotificationActionOptions::Destructive,
            // Writes over files, so not from a locked screen.
            Some("replace") => UNNotificationActionOptions::AuthenticationRequired,
            // Opens Waft, and only macOS can give it the keyboard focus.
            Some("details") => UNNotificationActionOptions::Foreground,
            _ => UNNotificationActionOptions::empty(),
        };
        actions.push(UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(&key),
            &NSString::from_str(&button.title),
            options,
        ));
        info.push((key, button.id));
    }
    let (keys, values): (Vec<_>, Vec<_>) = (info.iter())
        .map(|(key, value)| (NSString::from_str(key), NSString::from_str(value)))
        .unzip();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let info = NSDictionary::from_retained_objects(&keys, &values);
    // SAFETY: a dictionary of strings, which macOS can store.
    unsafe { content.setUserInfo(info.cast_unchecked::<AnyObject, AnyObject>()) };
    if !actions.is_empty() {
        content.setCategoryIdentifier(&category(&center, &actions));
    }
    let request =
        UNNotificationRequest::requestWithIdentifier_content_trigger(&tag, &content, None);
    let post = move || {
        let block = RcBlock::new(|err: *mut NSError| {
            // SAFETY: macOS passes a live error, or none.
            if let Some(err) = unsafe { err.as_ref() } {
                log::warn!("notification: {}", err.localizedDescription());
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&block));
    };
    if tauri::async_runtime::block_on(access()) != Access::Ask {
        return post();
    }
    // Never asked: macOS asks now, and this waits for the answer.
    let block = RcBlock::new(move |_: Bool, _: *mut NSError| post());
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &block,
    );
}

/// macOS works on a new notification for about 0.1 s after it says it is done,
/// and drops one with the same tag that follows a removal in that time: such
/// as "Sending", taken away for "Declined". So each tag gets a moment.
fn settle(tag: &str) {
    const MOMENT: Duration = Duration::from_millis(500);
    static CHANGED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    let mut changed = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    let changed = changed.get_or_insert_default();
    changed.retain(|_, at| at.elapsed() < MOMENT);
    if let Some(at) = changed.get(tag) {
        std::thread::sleep(MOMENT.saturating_sub(at.elapsed()));
    }
    changed.insert(tag.to_owned(), Instant::now());
}

/// The id of the category with these buttons, which describes only them and
/// never a transfer, so there are few. Registered beside those of older
/// notifications, whose buttons go with their category.
fn category(
    center: &UNUserNotificationCenter,
    actions: &[Retained<UNNotificationAction>],
) -> Retained<NSString> {
    let titles: Vec<_> = actions.iter().map(|a| a.title().to_string()).collect();
    let id = NSString::from_str(&format!("waft.{}", titles.join("|")));
    let category = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &id,
        &NSArray::from_retained_slice(actions),
        &NSArray::new(),
        UNNotificationCategoryOptions::empty(),
    );
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(
        move |known: std::ptr::NonNull<NSSet<UNNotificationCategory>>| {
            // SAFETY: macOS passes a live set for the call.
            let mut all = unsafe { known.as_ref() }.to_vec();
            all.retain(|c| *c.identifier() != *category.identifier());
            all.push(category.clone());
            UNUserNotificationCenter::currentNotificationCenter()
                .setNotificationCategories(&NSSet::from_retained_slice(&all));
            let _ = tx.send(());
        },
    );
    center.getNotificationCategoriesWithCompletionHandler(&block);
    if rx.recv_timeout(ANSWER_WAIT).is_err() {
        log::warn!("macOS didn't take a notification's buttons");
    }
    id
}
