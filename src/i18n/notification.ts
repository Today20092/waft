import type {
	ContentSummary,
	Notification,
	TransferPeer,
} from '@/core/bindings'
import { describeError } from '@/core/client'
import { formatFileSize } from '@/lib/format'
import { t } from '.'
import { outcomeParts } from './outcome'

/** "a photo" or "3 photos"; `form` is `kind` where it opens a sentence ("Photo"). */
function what(form: 'kind' | 'aKind', content: ContentSummary) {
	return t(`notify.${form}.${content.kind}`, { count: content.count })
}

/**
 * The other side. A stranger's own name is never here, only in `label`, so it
 * can't pass for a contact's. An empty name is private wording's: it says only
 * how well they are known.
 */
function who(peer: TransferPeer, place: 'start' | 'inside') {
	if (peer.kind !== 'stranger')
		return peer.name || t(`notify.private.${peer.kind}.${place}`)
	return t(`notify.${peer.name === null ? 'nearby' : 'stranger'}.${place}`)
}

/** "Pixel 8 (not in your contacts)", for a stranger that gave a name. */
function label(peer: TransferPeer | null | undefined) {
	return peer?.kind === 'stranger' && peer.name
		? t('notify.strangerName', { name: peer.name })
		: null
}

/** "a.jpg, b.jpg and 2 more". */
function listed(names: string[], count: number) {
	const more = count - names.length
	const list = names.join(', ')
	return more > 0
		? `${list} ${t('receiver.conflictsMore', { count: more })}`
		: list
}

/** The parts that say something, with a dot between. */
function joined(...parts: (string | null)[]) {
	return parts.filter(Boolean).join(' · ')
}

/** "Pixel 8 (not in your contacts) · IMG_2041.jpg · 3.2 MB". */
function details(
	peer: TransferPeer | null | undefined,
	content: ContentSummary
) {
	return joined(
		label(peer),
		content.names.length > 0 ? listed(content.names, content.count) : null,
		formatFileSize(content.size)
	)
}

/**
 * Words a core notification for the browser. The desktop and Android shell does
 * the same from `notify.en.json` (`src-tauri/src/notification_text.rs`).
 */
export function notificationText(note: Notification) {
	switch (note.key) {
		case 'incomingOffer': {
			const { from, content } = note
			if (note.insteadOf !== null)
				return {
					title: t('incomingRequest.insteadOf', {
						device: note.insteadOf || t('notify.private.otherDevice'),
					}),
					body: joined(
						t('notify.whatFrom', {
							what: what('kind', content),
							who: who(from, 'inside'),
						}),
						details(from, content)
					),
				}
			if (note.dropFolder !== null)
				return {
					title: t('notify.dropFolder.title', { who: who(from, 'start') }),
					body: joined(
						label(from),
						t('notify.dropFolder.body', {
							what: what('kind', content),
							folder: note.dropFolder || t('notify.private.folder'),
						})
					),
				}
			return {
				title: t('notify.incomingOffer.title', {
					who: who(from, 'start'),
					what: what('aKind', content),
				}),
				body: details(from, content),
			}
		}
		// The browser shows no buttons, so no Undo; the closes take one away.
		case 'offerDeclined':
		case 'clear':
		case 'offerClosed':
		case 'myDeviceClosed':
		case 'pairClosed':
			return null
		case 'receiveConflict': {
			const { from, names } = note
			const vars = { count: names.length, what: what('aKind', note.content) }
			return {
				title: from
					? t('notify.conflict.title', { ...vars, who: who(from, 'start') })
					: t('notify.conflict.titleUnknown', vars),
				// The first two; the receive screen shows the rest.
				body: joined(
					label(from),
					names.every((name) => !name)
						? t('notify.private.conflict')
						: t('notify.conflict.body', {
								names: listed(names.slice(0, 2), names.length),
							})
				),
			}
		}
		case 'myDeviceRequest':
			return {
				title: t('notify.myDevice.title'),
				body: note.name
					? t('notify.myDevice.body', { name: note.name })
					: t('notify.private.myDeviceRequest'),
			}
		case 'pairRequest':
			return {
				title: t('notify.pairRequest.title'),
				body: note.name
					? t('notify.pairRequest.body', { name: note.name })
					: t('notify.private.pairRequest'),
			}
		case 'received': {
			const { from, content } = note
			const body = details(from, content)
			if (note.alreadyHere) {
				const item = what('aKind', content)
				const sent = from
					? t('notify.whatFrom', { what: item, who: who(from, 'inside') })
					: item
				return { title: t('notify.alreadyHere', { what: sent }), body }
			}
			const vars = { what: what('kind', content) }
			return {
				title: from
					? t('notify.received.titleFrom', {
							...vars,
							who: who(from, 'inside'),
						})
					: t('notify.received.title', vars),
				body,
			}
		}
		case 'sending': {
			const { to, content } = note
			const vars = { what: what('aKind', content) }
			const person = to ? who(to, 'inside') : null
			return {
				title: person
					? t('notify.sendingWhatTo', { ...vars, who: person })
					: t('notify.sendingWhat', vars),
				body: joined(
					note.byApp ? t('notify.byApp') : null,
					note.queued ? t('notify.queued') : null,
					details(to, content)
				),
			}
		}
		case 'sent': {
			const { to, content } = note
			const vars = { what: what('kind', content) }
			return {
				title: to
					? t('notify.sent.titleTo', { ...vars, who: who(to, 'inside') })
					: t('notify.sent.title', vars),
				body: details(to, content),
			}
		}
		case 'sendEnded': {
			const { to, content } = note
			const [title = '', ...rest] = outcomeParts(note.results)
			const sent = what('kind', content)
			return {
				title,
				body: joined(
					...rest,
					to
						? t('notify.whatTo', { what: sent, who: who(to, 'inside') })
						: sent,
					label(to)
				),
			}
		}
		case 'transferFailed': {
			const { peer } = note
			return {
				title: peer
					? t(`notify.transferFailed.${note.sending ? 'to' : 'from'}`, {
							who: who(peer, 'inside'),
						})
					: t(note.sending ? 'outcome.failed' : 'notify.transferFailed.title'),
				body: note.error
					? joined(label(peer), describeError(note.error))
					: t('notify.private.failed'),
			}
		}
	}
}
