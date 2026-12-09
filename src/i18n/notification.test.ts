import { describe, expect, it } from 'vitest'
import type { CoreError, Notification } from '@/core/bindings'
import { notificationText } from './notification'

const failed = (error: CoreError): Notification => ({
	key: 'transferFailed',
	error,
})

describe('notificationText', () => {
	it.each<[Notification, string, string]>([
		[
			{ key: 'incomingOffer', id: 't', name: 'Sam', count: 1 },
			'Sam wants to send you files',
			'1 item',
		],
		[
			{ key: 'incomingOffer', id: 't', name: null, count: 3 },
			'A nearby device wants to send you files',
			'3 items',
		],
		[
			{
				key: 'incomingOffer',
				id: 't',
				name: 'Sam',
				count: 1,
				insteadOf: 'Phone',
			},
			'A send for Phone is waiting. Take it here instead?',
			'1 item',
		],
		[
			{
				key: 'incomingOffer',
				id: 't',
				name: 'Sam',
				count: 1,
				dropFolder: 'Scans',
			},
			'Sam wants to keep sending you files',
			'From Scans. Open Waft to choose: accepting lets its later files arrive without asking.',
		],
		// A peer's name is text, never a template.
		[
			{ key: 'pairRequest', id: 'p', name: '{name} {count}' },
			'Pair request',
			'{name} {count} wants to pair with this device',
		],
		[
			{ key: 'receiveConflict', id: 't', name: 'Sam', names: ['a', 'b', 'c'] },
			'Sam is sending files with the same names as yours',
			'a, b and 1 more. The receive waits until you choose.',
		],
		// A file's name is text, never a template.
		[
			{ key: 'receiveConflict', id: 't', name: null, names: ['{names}'] },
			'Some files already exist',
			'{names}. The receive waits until you choose.',
		],
		[{ key: 'received', count: 0, alreadyHere: false }, 'Received', '0 items'],
		[
			{ key: 'received', count: 2, alreadyHere: true },
			'Already on this device',
			'2 items',
		],
		[{ key: 'sent', count: 1 }, 'Sent', '1 item'],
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
		expect(notificationText({ key: 'offerDeclined', id: 't' })).toBeNull()
		expect(notificationText({ key: 'offerClosed', id: 't' })).toBeNull()
	})
})
