import type { Notification } from '@/core/bindings'
import { describeError } from '@/core/client'
import { t } from '.'

/**
 * Words a core notification for the browser. The desktop and Android shell does
 * the same from `notify.en.json` (`src-tauri/src/notification_text.rs`).
 */
export function notificationText(note: Notification) {
	switch (note.key) {
		case 'incomingOffer': {
			const name = note.name ?? t('notify.nearbyDevice')
			const items = t('notify.items', { count: note.count })
			if (note.insteadOf)
				return {
					title: t('incomingRequest.insteadOf', { device: note.insteadOf }),
					body: items,
				}
			if (note.dropFolder)
				return {
					title: t('notify.dropFolder.title', { name }),
					body: t('notify.dropFolder.body', { folder: note.dropFolder }),
				}
			return { title: t('notify.incomingOffer.title', { name }), body: items }
		}
		// The browser shows no buttons, so no Undo; the closes take one away.
		case 'offerDeclined':
		case 'offerClosed':
		case 'pairClosed':
			return null
		case 'receiveConflict': {
			// The first two; the receive screen shows the rest.
			const more = note.names.length - 2
			const listed = note.names.slice(0, 2).join(', ')
			return {
				title: note.name
					? t('notify.conflict.title', { name: note.name })
					: t('receiveScreen.conflictTitle'),
				body: t('notify.conflict.body', {
					names:
						more > 0
							? `${listed} ${t('receiver.conflictsMore', { count: more })}`
							: listed,
				}),
			}
		}
		case 'pairRequest':
			return {
				title: t('notify.pairRequest.title'),
				body: t('notify.pairRequest.body', { name: note.name }),
			}
		case 'received':
		case 'sent':
			return {
				title:
					note.key === 'received' && note.alreadyHere
						? t('notify.alreadyHere')
						: t(`notify.${note.key}.title`),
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
