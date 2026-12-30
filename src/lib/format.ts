import type { Contact as Face } from '@/components/sections/ContactFace'
import type { Stage } from '@/components/sections/RecipientProgress'
import type {
	Contact,
	IncomingOffer,
	ItemSummary,
	NearbyDevice,
	Recipient,
	Route,
	TransferView,
} from '@/core'
import { recipientKey } from '@/core/transfers'
import { t } from '@/i18n'

const units = ['B', 'KB', 'MB', 'GB', 'TB']

/** 1536 -> "1.5 KB". */
export function formatFileSize(bytes: number): string {
	let value = bytes
	let unit = 0
	while (value >= 1024 && unit < units.length - 1) {
		value /= 1024
		unit++
	}
	return `${unit === 0 ? Math.round(value) : value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`
}

/** Whole percent done, rounded down: 99.6% still reads 99 until it is done. */
export function percent(done: number, total: number): number {
	return total > 0 ? Math.floor((done / total) * 100) : 0
}

/**
 * Which item is moving when `done` of `total` bytes have moved, given the
 * items' sizes in send order. iroh fetches a send's files one after another in
 * that order, so the byte count says which one is on its way.
 */
export function fileAt(sizes: number[], done: number, total: number): number {
	const sum = sizes.reduce((a, b) => a + b, 0)
	// A sealed send is a little bigger than its files, so compare shares, not bytes.
	const moved = total > 0 ? (done / total) * sum : 0
	let end = 0
	for (let i = 0; i < sizes.length; i++) {
		end += sizes[i]
		if (moved < end) return i
	}
	return Math.max(0, sizes.length - 1)
}

const KINDS = ['phone', 'tablet', 'browser'] as const

/** A kind from a newer version, or none from an older one, reads as a computer. */
export function deviceKind(kind: string | undefined) {
	return KINDS.find((k) => k === kind) ?? 'computer'
}

/** "Phone", "Computer"…: what kind of device this is, in words. */
export function deviceLabel(kind: string | undefined) {
	return t(`device.kind.${deviceKind(kind)}`)
}

/** This build's Waft protocol level: `PROTOCOL_VERSION` in crates/waft-core/src/waft_profile.rs (format.test.ts keeps them equal). */
export const PROTOCOL_VERSION = 4

/**
 * "Running an older version of Waft (0.10.0)." for one of my devices that has
 * connected and speaks an older protocol than this build; undefined otherwise.
 * Someone else's device is theirs to update.
 */
export function olderVersion(contact: Contact): string | undefined {
	// shortcut: a contact stored before #461 reads protocol 0 until it reconnects,
	// so an updated device may show the hint once; upgrade if the core marks unknown levels.
	if (
		contact.kind !== 'myDevice' ||
		// Never met, its protocol is a default 0. The core sets `lastSeenMs`
		// only on disconnect, so a device online now has met us too.
		(contact.lastSeenMs == null && !contact.online) ||
		contact.protocol >= PROTOCOL_VERSION
	)
		return undefined
	return contact.appVersion
		? t('contacts.olderVersion', { version: contact.appVersion })
		: t('contacts.older')
}

/** Whether a send reaches it now: over a network, or through Bluetooth. */
export const isReachable = (c: Contact) => c.online || c.overBluetooth === true

/** A contact as the face components draw it. */
export function toFace(contact: Contact): Face {
	return {
		id: contact.id,
		name: contact.name,
		device: deviceLabel(contact.deviceKind),
		photo: contact.photo ?? undefined,
		// A paired device without a picture wears its device icon.
		icon: deviceKind(contact.deviceKind),
		presence: isReachable(contact) ? 'online' : 'offline',
		seed: contact.id,
	}
}

const relative = new Intl.RelativeTimeFormat('en', { numeric: 'auto' })
const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
	['day', 86_400_000],
	['hour', 3_600_000],
	['minute', 60_000],
]

/** "2 hours ago", "yesterday", "now". */
export function timeAgo(ms: number, now = Date.now()): string {
	const elapsed = now - ms
	for (const [unit, size] of UNITS) {
		if (elapsed >= size)
			return relative.format(-Math.floor(elapsed / size), unit)
	}
	return relative.format(0, 'second')
}

/** "photo.jpg" or "photo.jpg + 3". */
export function itemsTitle(items: ItemSummary[]): string {
	// Sent text (#142) is named by its first line, not its file.
	const words = items[0]?.text?.trim().split('\n')[0]?.slice(0, 80)
	const first = words || (items[0]?.name ?? t('history.row.unknownItem'))
	return items.length > 1 ? `${first} + ${items.length - 1}` : first
}

export function routeLabel(route: Route): string {
	return t(
		route === 'local'
			? 'sendScreen.routeLocal'
			: route === 'direct'
				? 'sendScreen.routeDirect'
				: route === 'held'
					? 'sendScreen.routeHeld'
					: 'sendScreen.routeRelay'
	)
}

/** Before this, a relay route may still upgrade to direct, so it isn't named yet. */
export const RELAY_LABEL_AFTER_MS = 5000

/** "about 40 s left", "about 3 min left": rounded up, since early is welcome and late isn't. */
export function timeLeft(seconds: number): string {
	const rounded = Math.max(5, Math.ceil(seconds / 5) * 5)
	if (rounded < 60) return t('sendScreen.secondsLeft', { count: rounded })
	if (seconds < 3600)
		return t('sendScreen.minutesLeft', { count: Math.ceil(seconds / 60) })
	return t('sendScreen.hoursLeft', { count: Math.ceil(seconds / 3600) })
}

/**
 * How fast a running transfer goes and how long is left:
 * "38 MB/s · about 5 s left". The route is named only where it explains the
 * speed: "On local network · …", "Via relay · …"; a direct route says nothing
 * worth knowing. Undefined until there's a route, or with nothing to say.
 */
export function routeStatus(
	transfer: TransferView,
	now = Date.now()
): string | undefined {
	const { route } = transfer
	if (!route) return undefined
	if (route === 'relay' && now - transfer.startedAtMs < RELAY_LABEL_AFTER_MS)
		return undefined
	const rate = transfer.bytesPerSecond
	if (route === 'direct' && !rate) return undefined
	const parts =
		rate > 0
			? [
					`${formatFileSize(rate)}/s`,
					timeLeft(Math.max(transfer.total - transfer.done, 0) / rate),
				]
			: ['…']
	if (route !== 'direct') parts.unshift(routeLabel(route))
	return parts.join(' · ')
}

/** Every byte has moved, so what's left is the saving and the word of it. An
 * empty file has none to move. */
export const allMoved = (transfer: TransferView, key?: string): boolean => {
	const moved = key === undefined ? transfer : transfer.progress[key]
	return moved ? moved.done >= moved.total : transfer.total === 0
}

/**
 * Where a running transfer is, for a row that stands for all of it, and what
 * to say about it. `choosing`: this device has yet to say what happens to
 * names it already has.
 */
export function runningStage(
	transfer: TransferView,
	choosing = false
): { stage: Stage; status?: string } {
	if (transfer.cancelling)
		return { stage: 'stopping', status: t('transfer.cancelRequested') }
	if (transfer.direction === 'receive') {
		if (choosing)
			return { stage: 'asking', status: t('transfer.choosingNames') }
		if (!transfer.items.length)
			return { stage: 'asking', status: t('receiver.connectingToSender') }
		const from = transfer.recipients.map(
			(r) => transfer.states[recipientKey(r)]
		)
		if (from.some((state) => state?.kind === 'waiting'))
			return { stage: 'asking', status: t('transfer.senderPaused') }
		return allMoved(transfer)
			? { stage: 'finishing', status: t('transfer.saving') }
			: { stage: 'moving', status: routeStatus(transfer) }
	}
	const kinds = transfer.recipients.map(recipientKey).map((key) => {
		const kind = transfer.states[key]?.kind ?? 'connecting'
		return kind === 'transferring' && allMoved(transfer, key) ? 'moved' : kind
	})
	if (kinds.includes('transferring'))
		return { stage: 'moving', status: routeStatus(transfer) }
	if (kinds.includes('moved'))
		return { stage: 'finishing', status: t('transfer.waitingConfirm') }
	// A link or code waits for someone to use it, not for an answer.
	if (
		transfer.recipients.some((r) => r.kind === 'link' || r.kind === 'wormhole')
	)
		return { stage: 'asking' }
	return {
		stage: 'asking',
		status: kinds.includes('waiting')
			? t('sendScreen.waitingAccept')
			: t('receiver.connectingToSender'),
	}
}

// Cancel asks first once a transfer has moved this much or run this long.
const STOP_ASKS_AFTER_BYTES = 50 * 1024 * 1024
const STOP_ASKS_AFTER_MS = 10_000

/** A slip on Cancel would throw away a long transfer, so past a little work it asks first. */
export function asksBeforeStop(transfer: TransferView, now = Date.now()) {
	if (!transfer.done || transfer.outcome) return false
	return (
		transfer.done >= STOP_ASKS_AFTER_BYTES ||
		now - transfer.startedAtMs >= STOP_ASKS_AFTER_MS
	)
}

/**
 * A save folder as people know it. Android hands out SAF tree URIs
 * (`content://…/tree/primary%3ADownload%2FWaft`); show the path after the
 * volume (`Download/Waft`), or the volume itself for its root.
 */
export function folderLabel(path: string): string {
	if (!path.startsWith('content://')) return path
	const tree = path.match(/\/tree\/([^/]+)/)?.[1]
	if (!tree) return path
	let id: string
	try {
		id = decodeURIComponent(tree)
	} catch {
		return path
	}
	const colon = id.indexOf(':')
	return id.slice(colon + 1) || id.slice(0, colon) || path
}

/**
 * The name a request link carries (its fragment's third part, base64url), or
 * null. The maker's own word: shown to the person sending, never trusted.
 */
export function requestLinkName(link: string): string | null {
	const part = link.split('#')[1]?.split('.')[2]
	if (!part) return null
	try {
		const base64 = part.replace(/-/g, '+').replace(/_/g, '/')
		const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))
		return (
			new TextDecoder('utf-8', { fatal: true }).decode(bytes).trim() || null
		)
	} catch {
		return null
	}
}

/** What a device in Nearby runs when it isn't Waft. */
export function nearbyAppName(
	device: Pick<NearbyDevice, 'app' | 'appName'>
): string | undefined {
	if (device.app === 'localSend') return t('nearby.localSend')
	if (device.app === 'peerDrop') return device.appName || t('nearby.app')
	return undefined
}

/** Who sent `offer`, as a face. Someone not in contacts goes by the name they
 * gave, or their name in Nearby. */
export function offerFace(
	offer: Pick<IncomingOffer, 'from' | 'sender'>,
	contacts: Contact[],
	nearby: NearbyDevice[]
): Face {
	const contact = contacts.find((c) => c.id === offer.from)
	if (contact) return toFace(contact)
	const near = nearby.find((d) => d.id === offer.from)
	return {
		name: offer.sender?.name ?? near?.name ?? t('history.row.unknownDevice'),
		photo: offer.sender?.photo ?? undefined,
		seed: offer.from,
		device: near && nearbyAppName(near),
	}
}

/**
 * The folder a file Waft saved on Android is in, to show it there:
 * `reveal_in_folder` opens the file itself. Undefined when `saved` is already
 * a folder, as after a receive of several files.
 */
export function androidFolderOf(saved: string): string | undefined {
	const tree = saved.match(/^(content:\/\/[^/]+\/tree\/[^/]+)\/document\//)
	if (tree) return tree[1]
	const downloads = 'content://media/external/downloads'
	return saved.startsWith('content://media/') && saved !== downloads
		? downloads
		: undefined
}

/** The id a face is picked by on the Send screen, for a contact or Nearby recipient. */
export function pickId(recipient: Recipient): string {
	if (recipient.kind === 'contact') return recipient.id
	return recipient.kind === 'nearby' ? recipient.deviceId : ''
}
