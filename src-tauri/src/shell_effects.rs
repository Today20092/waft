//! What the shell does on the OS when the core's state changes.

use std::sync::Arc;

use waft_core::{Core, CoreEvent};

use crate::platform::AppPlatform;

/// Keeps presence (and on phones the theme, push wakes, share targets and
/// transfer progress) in step with the core. Calls into Kotlin or Swift can be
/// slow, so they run on their own thread and never hold up the events the UI
/// is waiting for.
pub fn spawn(core: Arc<Core>, platform: Arc<AppPlatform>) {
    let mut effects = core.subscribe();
    #[cfg(target_os = "android")]
    let mut push = {
        let settings = core.settings();
        (settings.wake_by_push, settings.notifications)
    };
    tauri::async_runtime::spawn_blocking(move || {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            // None: some were missed, so apply the current state whole.
            let event = match effects.blocking_recv() {
                Ok(event) => Some(event),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => break,
            };
            let (mut fresh_settings, mut fresh_contacts) = (None, None);
            let settings = match &event {
                Some(CoreEvent::Settings(settings)) => Some(settings),
                None => Some(&*fresh_settings.insert(core.settings())),
                _ => None,
            };
            let contacts = match &event {
                Some(CoreEvent::Contacts(contacts)) => Some(contacts),
                None => Some(&*fresh_contacts.insert(core.contacts())),
                _ => None,
            };
            if settings.is_some() || contacts.is_some() {
                platform.set_presence(core.wants_presence());
            }
            #[cfg(target_os = "android")]
            if let Some(settings) = settings {
                crate::android::set_theme(settings.theme);
                if (settings.wake_by_push, settings.notifications) != push {
                    push = (settings.wake_by_push, settings.notifications);
                    crate::android::set_push(push.0, push.1);
                }
            }
            #[cfg(target_os = "ios")]
            if let Some(settings) = settings {
                crate::ios::set_theme(settings.theme);
            }
            #[cfg(target_os = "android")]
            if let Some(contacts) = contacts {
                crate::android::set_share_targets(contacts);
            }
            #[cfg(target_os = "android")]
            if let Some(CoreEvent::Transfer(waft_core::TransferEvent {
                change:
                    waft_core::TransferChange::Started {
                        direction: waft_core::Direction::Send,
                        recipients,
                        ..
                    },
                ..
            })) = &event
            {
                crate::android::used_share_targets(recipients);
            }
            #[cfg(target_os = "android")]
            if matches!(
                event,
                None | Some(CoreEvent::Transfer(_) | CoreEvent::Settings(_))
            ) {
                use waft_core::{TransferChange, TransferEvent};
                let progress = matches!(
                    event,
                    Some(CoreEvent::Transfer(TransferEvent {
                        change: TransferChange::Progress { .. },
                        ..
                    }))
                );
                // A settings change can make the current title private.
                // Ordinary progress still shares the normal posting budget.
                let redact = settings.is_some_and(|s| {
                    s.notify_private || !s.notifications || s.notify_attention_only
                });
                crate::android::show_progress(&core, progress, redact);
            }
        }
    });
}
