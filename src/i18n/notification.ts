import type { Notification } from '@/core/bindings'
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
			const { kind, ...vars } = note.error
			return {
				title: t('notify.transferFailed.title'),
				body: t(`notify.error.${kind}`, vars),
			}
		}
	}
}
