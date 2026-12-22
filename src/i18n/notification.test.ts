import { describe, expect, it } from 'vitest'
import type {
	ContentSummary,
	CoreError,
	Notification,
	TransferPeer,
} from '@/core/bindings'
import { notificationText } from './notification'
import privateCases from './notify.private.cases.json'

const failed = (error: CoreError): Notification => ({
	key: 'transferFailed',
	id: 't',
	error,
	peer: null,
	sending: false,
	action: null,
})

const laptop: TransferPeer = { kind: 'myDevice', name: 'Laptop' }
const sara: TransferPeer = { kind: 'contact', name: 'Sara' }
// A peer's name is text, never a template.
const stranger: TransferPeer = { kind: 'stranger', name: '{what} 8' }
const nobody: TransferPeer = { kind: 'stranger', name: null }
const photo: ContentSummary = {
	kind: 'photo',
	count: 1,
	size: 3_355_443,
	names: ['IMG_2041.jpg'],
}
const videos: ContentSummary = {
	kind: 'video',
	count: 3,
	size: 1_288_490_189,
	names: ['a.mp4', 'b.mp4'],
}
const mixed: ContentSummary = {
	kind: 'mixed',
	count: 3,
	size: 12_582_912,
	names: [],
}
const offer = (
	from: TransferPeer,
	content: ContentSummary,
	rest: { insteadOf?: string; dropFolder?: string } = {}
): Notification => ({
	key: 'incomingOffer',
	id: 't',
	question: 'q',
	from,
	content,
	insteadOf: null,
	dropFolder: null,
	...rest,
})

describe('notificationText', () => {
	// The same cases as src-tauri/src/notification_text.rs.
	it.each(privateCases as unknown as [Notification, string, string][])(
		'names nobody under private wording: %j',
		(note, title, body) => {
			expect(notificationText(note)).toEqual({ title, body })
		}
	)

	it.each<[Notification, string, string]>([
		[offer(laptop, mixed), 'Laptop wants to send you 3 items', '12 MB'],
		[
			offer(sara, photo),
			'Sara wants to send you a photo',
			'IMG_2041.jpg · 3.2 MB',
		],
		[
			offer(stranger, videos),
			'Someone not in your contacts wants to send you 3 videos',
			'{what} 8 (not in your contacts) · a.mp4, b.mp4 and 1 more · 1.2 GB',
		],
		[offer(nobody, mixed), 'Someone nearby wants to send you 3 items', '12 MB'],
		[
			offer(sara, photo, { insteadOf: 'Phone' }),
			'A send for Phone is waiting. Take it here instead?',
			'Photo from Sara · IMG_2041.jpg · 3.2 MB',
		],
		[
			offer(sara, videos, { dropFolder: 'Scans' }),
			'Sara wants to keep sending you files',
			'3 videos from Scans. Open Waft to choose: accepting lets its later files arrive without asking.',
		],
		[
			{ key: 'pairRequest', id: 'p', name: '{name} {count}' },
			'Pair request',
			'{name} {count} wants to pair with this device',
		],
		[
			{
				key: 'receiveConflict',
				id: 't',
				question: 'q',
				from: stranger,
				content: videos,
				names: ['a', 'b', 'c'],
			},
			'Someone not in your contacts is sending you 3 videos, and some names are already taken',
			'{what} 8 (not in your contacts) · a, b and 1 more. The receive waits until you choose.',
		],
		[
			{
				key: 'receiveConflict',
				id: 't',
				question: 'q',
				from: null,
				content: photo,
				names: ['{names}'],
			},
			"You're receiving a photo, and that name is already taken",
			'{names}. The receive waits until you choose.',
		],
		[
			{
				key: 'received',
				id: 't',
				alert: 't',
				saved: true,
				from: laptop,
				content: photo,
				alreadyHere: false,
			},
			'Photo received from Laptop',
			'IMG_2041.jpg · 3.2 MB',
		],
		[
			{
				key: 'received',
				id: 't',
				alert: 't',
				saved: true,
				from: null,
				content: mixed,
				alreadyHere: false,
			},
			'3 items received',
			'12 MB',
		],
		[
			{
				key: 'received',
				id: 't',
				alert: 't',
				saved: true,
				from: laptop,
				content: photo,
				alreadyHere: true,
			},
			'Already on this device: a photo from Laptop',
			'IMG_2041.jpg · 3.2 MB',
		],
		[
			{ key: 'sent', id: 't', alert: 't', to: sara, content: videos },
			'3 videos sent to Sara',
			'a.mp4, b.mp4 and 1 more · 1.2 GB',
		],
		[
			{ key: 'sent', id: 't', alert: 't', to: null, content: photo },
			'Photo sent',
			'IMG_2041.jpg · 3.2 MB',
		],
		[
			{
				key: 'transferFailed',
				id: 't',
				error: { kind: 'busy' },
				peer: stranger,
				sending: true,
				action: 'sendAgain',
			},
			'Transfer to someone not in your contacts failed',
			'{what} 8 (not in your contacts) · That device is busy with another transfer. Try again soon.',
		],
		[
			{
				key: 'sendEnded',
				id: 't',
				to: null,
				content: videos,
				results: [
					{ delivery: 'delivered', items: null },
					{ delivery: 'declined', items: null },
				],
				action: null,
			},
			'1 of 2 delivered',
			'1 declined · 3 videos',
		],
		[
			{
				key: 'sending',
				id: 't',
				to: { kind: 'myDevice', name: 'Pixel 8' },
				content: videos,
				queued: true,
				byApp: true,
			},
			'Sending 3 videos to Pixel 8',
			'Asked for by another app · Waits until that device is online · a.mp4, b.mp4 and 1 more · 1.2 GB',
		],
		[
			failed({ kind: 'notFound', what: 'why' }),
			'Transfer failed',
			'The why no longer exists.',
		],
		[failed({ kind: 'invalidInput', reason: 'why' }), 'Transfer failed', 'Why'],
		[
			failed({ kind: 'unimplemented', feature: 'why' }),
			'Transfer failed',
			"Why isn't available yet.",
		],
		[
			failed({ kind: 'storage', reason: 'why' }),
			'Transfer failed',
			"Couldn't save: why",
		],
		[
			failed({ kind: 'network', reason: 'why' }),
			'Transfer failed',
			'Network problem: why',
		],
		[
			failed({ kind: 'platform', reason: 'why' }),
			'Transfer failed',
			'Device problem: why',
		],
	])('words %o', (note, title, body) => {
		expect(notificationText(note)).toEqual({ title, body })
	})

	it('shows nothing for a declined or closed offer', () => {
		expect(
			notificationText({ key: 'offerDeclined', id: 't', question: 'q' })
		).toBeNull()
		expect(notificationText({ key: 'offerClosed', id: 't' })).toBeNull()
	})
})
