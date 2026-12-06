import type { Notification } from '@/core/bindings'
import { describeError } from '@/core/client'
import { t } from '.'

/**
 * Words a core notification for the browser. The desktop and Android shell does
 * the same from `notify.en.json` (`src-tauri/src/notification_text.rs`).
 */
export function notificationText(note: Notification) {
	switch (note.key) {
		case 'incomingOffer':
			return {
				title: t('notify.incomingOffer.title', {
					name: note.name ?? t('notify.nearbyDevice'),
				}),
				body: t('notify.items', { count: note.count }),
			}
		// The browser shows no buttons, so no Undo, and can't take one back.
		case 'offerDeclined':
		case 'offerClosed':
			return null
		case 'pairRequest':
			return {
				title: t('notify.pairRequest.title'),
				body: t('notify.pairRequest.body', { name: note.name }),
			}
		case 'received':
		case 'sent':
			return {
				title: t(`notify.${note.key}.title`),
				body: t('notify.items', { count: note.count }),
			}
		case 'transferFailed': {
			return {
				title: t('notify.transferFailed.title'),
				body: describeError(note.error),
			}
		}
	}
}
