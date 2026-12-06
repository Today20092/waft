import { describe, expect, it } from 'vitest'
import { applyProgress, applySnapshot, type Contact, type Route } from '@/core'
import {
	fileAt,
	folderLabel,
	isDeclined,
	percent,
	routeStatus,
	timeAgo,
	toFace,
} from './format'

function running(route: Route) {
	const link = { kind: 'link' } as const
	let state = applySnapshot(
		{},
		[
			{
				id: 't',
				direction: 'send',
				items: [{ name: 'a', size: 100 * 1024 * 1024 }],
				recipients: [link],
				done: 0,
				total: 100 * 1024 * 1024,
				states: {},
				progress: {},
				routes: { link: route },
				route,
				link: null,
				linkExpiresAtMs: null,
				wormholeCode: null,
				outcome: null,
			},
		],
		0
	)
	// 38 MB in the first second.
	state = applyProgress(
		state,
		{
			id: 't',
			change: {
				kind: 'progress',
				recipient: link,
				done: 38 * 1024 * 1024,
				total: 1,
			},
		},
		1000
	)
	return state.t as NonNullable<typeof state.t>
}

describe('fileAt', () => {
	it('names the file the moved bytes have reached, in send order', () => {
		const sizes = [10, 100, 1, 30]
		expect(fileAt(sizes, 0, 141)).toBe(0)
		expect(fileAt(sizes, 9, 141)).toBe(0)
		expect(fileAt(sizes, 10, 141)).toBe(1)
		expect(fileAt(sizes, 110, 141)).toBe(2)
		expect(fileAt(sizes, 141, 141)).toBe(3)
	})

	it('reads a sealed send by share, since its total is a little bigger', () => {
		expect(fileAt([50, 50], 59, 120)).toBe(0)
		expect(fileAt([50, 50], 61, 120)).toBe(1)
	})

	it('stays on the first file before any total is known', () => {
		expect(fileAt([5, 5], 0, 0)).toBe(0)
		expect(fileAt([], 0, 0)).toBe(0)
	})
})

describe('percent', () => {
	it('rounds down, and says 0 with nothing to move', () => {
		expect(percent(996, 1000)).toBe(99)
		expect(percent(1000, 1000)).toBe(100)
		expect(percent(5, 0)).toBe(0)
	})
})

describe('routeStatus', () => {
	it('names the route with the speed', () => {
		expect(routeStatus(running('local'), 1000)).toBe(
			'On local network · 38 MB/s'
		)
		expect(routeStatus(running('direct'), 1000)).toBe('Direct · 38 MB/s')
	})

	it('waits 5 s before calling a route relayed, since it may go direct', () => {
		expect(routeStatus(running('relay'), 1000)).toBeUndefined()
		expect(routeStatus(running('relay'), 5000)).toBe('Via relay · 38 MB/s')
	})
})

describe('timeAgo', () => {
	it('picks the largest whole unit', () => {
		expect(timeAgo(0, 30_000)).toBe('now')
		expect(timeAgo(0, 2 * 3_600_000 + 5)).toBe('2 hours ago')
		expect(timeAgo(0, 86_400_000)).toBe('yesterday')
	})
})

describe('toFace', () => {
	const contact: Contact = {
		id: 'a',
		name: 'Ayoub',
		kind: 'person',
		seals: true,
		holds: false,
		holdsForContacts: false,
		trusted: false,
		blocked: false,
		pairedAtMs: 0,
		online: true,
		lastSeenMs: null,
		photo: null,
		renamed: false,
		ownName: 'Ada',
		favorite: false,
		deviceKind: 'phone',
		myDeviceRequest: null,
		devices: [],
		route: null,
		acceptedDropFolders: [],
		saveDir: null,
	}
	const kind = (deviceKind: string | undefined) =>
		toFace({ ...contact, deviceKind: deviceKind as Contact['deviceKind'] })
			.device

	it('labels the device kind, and a computer when it is unknown or missing', () => {
		expect(kind('phone')).toBe('Phone')
		expect(kind('tablet')).toBe('Tablet')
		expect(kind('toaster')).toBe('Computer')
		expect(kind(undefined)).toBe('Computer')
	})
})

describe('folderLabel', () => {
	it('names an Android SAF tree by its path on the volume', () => {
		const base = 'content://com.android.externalstorage.documents/tree/'
		expect(folderLabel(`${base}primary%3AWaftTest`)).toBe('WaftTest')
		expect(folderLabel(`${base}primary%3ADownload%2FWaft`)).toBe(
			'Download/Waft'
		)
		expect(folderLabel(`${base}1A2B-3C4D%3APhotos`)).toBe('Photos')
		expect(folderLabel(`${base}primary%3A`)).toBe('primary')
		expect(
			folderLabel(`${base}primary%3AWaftTest/document/primary%3AWaftTest%2Fa`)
		).toBe('WaftTest')
	})
	it('leaves plain paths alone', () => {
		expect(folderLabel('C:UsersmeDownloads')).toBe('C:UsersmeDownloads')
		expect(folderLabel('/home/me/Downloads')).toBe('/home/me/Downloads')
	})
})

describe('isDeclined', () => {
	it('tells a decline from other failures', () => {
		const failed = (reason: string) =>
			({ kind: 'failed', error: { kind: 'invalidInput', reason } }) as const
		expect(isDeclined(failed('the recipient declined'))).toBe(true)
		expect(isDeclined(failed('something else'))).toBe(false)
		expect(isDeclined({ kind: 'cancelled' })).toBe(false)
	})
})
