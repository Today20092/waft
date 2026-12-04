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
		// A peer's name is text, never a template.
		[
			{ key: 'pairRequest', name: '{name} {count}' },
			'Pair request',
			'{name} {count} wants to pair with this device',
		],
		[{ key: 'received', count: 0 }, 'Received', '0 items'],
		[{ key: 'sent', count: 1 }, 'Sent', '1 item'],
		[
			failed({ kind: 'notFound', what: 'why' }),
			'Transfer failed',
			'why not found',
		],
		[
			failed({ kind: 'invalidInput', reason: 'why' }),
			'Transfer failed',
			'invalid input: why',
		],
		[
			failed({ kind: 'unimplemented', feature: 'why' }),
			'Transfer failed',
			'why is not implemented yet',
		],
		[
			failed({ kind: 'storage', reason: 'why' }),
			'Transfer failed',
			'storage failed: why',
		],
		[
			failed({ kind: 'network', reason: 'why' }),
			'Transfer failed',
			'network failed: why',
		],
		[
			failed({ kind: 'platform', reason: 'why' }),
			'Transfer failed',
			'platform failed: why',
		],
	])('words %o', (note, title, body) => {
		expect(notificationText(note)).toEqual({ title, body })
	})
})
