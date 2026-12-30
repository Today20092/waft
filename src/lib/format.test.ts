import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import { applyProgress, applySnapshot, type Contact, type Route } from '@/core'
import {
	androidFolderOf,
	fileAt,
	folderLabel,
	PROTOCOL_VERSION,
	percent,
	requestLinkName,
	routeStatus,
	runningStage,
	timeAgo,
	timeLeft,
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
				results: {},
				progress: {},
				routes: { link: route },
				route,
				link: null,
				linkExpiresAtMs: null,
				wormholeCode: null,
				cancelling: false,
				outcome: null,
			},
		],
		0
	)
	// 38 MB in the first second.
	for (const [at, done] of [
		[0, 0],
		[1000, 38 * 1024 * 1024],
	] as const)
		state = applyProgress(
			state,
			{
				id: 't',
				change: {
					kind: 'progress',
					recipient: link,
					done,
					total: 1024 * 1024 * 1024,
				},
			},
			at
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
	it('gives the speed and time left, naming only a route that explains the speed', () => {
		expect(routeStatus(running('local'), 1000)).toBe(
			'On local network · 38 MB/s · about 30 s left'
		)
		expect(routeStatus(running('direct'), 1000)).toBe(
			'38 MB/s · about 30 s left'
		)
	})

	it('gives no estimate without a speed to go by', () => {
		const still = (route: Route) => ({ ...running(route), bytesPerSecond: 0 })
		expect(routeStatus(still('direct'), 1000)).toBeUndefined()
		expect(routeStatus(still('local'), 1000)).toBe('On local network · …')
	})

	it('waits 5 s before calling a route relayed, since it may go direct', () => {
		expect(routeStatus(running('relay'), 1000)).toBeUndefined()
		expect(routeStatus(running('relay'), 5000)).toBe(
			'Via relay · 38 MB/s · about 30 s left'
		)
	})
})

describe('runningStage', () => {
	const sam = { kind: 'contact', id: 'sam' } as const
	const ana = { kind: 'contact', id: 'ana' } as const
	type View = ReturnType<typeof running>
	const send = (more: Partial<View>): View => ({
		...running('direct'),
		recipients: [sam],
		done: 5,
		total: 10,
		...more,
	})
	const receive = (more: Partial<View>) =>
		send({ direction: 'receive', ...more })
	const at = (done: number, total = 10) => ({ 'contact:sam': { done, total } })
	const going = { 'contact:sam': { kind: 'transferring' } } as const

	it.each<[string, View, boolean, string, string | undefined]>([
		['not reached', send({}), false, 'asking', 'Connecting…'],
		[
			'asked',
			send({ states: { 'contact:sam': { kind: 'waiting' } } }),
			false,
			'asking',
			'Waiting for them to accept',
		],
		[
			'on its way',
			send({ states: going, progress: at(5), bytesPerSecond: 0 }),
			false,
			'moving',
			undefined,
		],
		[
			'all sent',
			send({ states: going, progress: at(10) }),
			false,
			'finishing',
			'Waiting for confirmation',
		],
		[
			'an empty file',
			send({ states: going, progress: {}, done: 0, total: 0 }),
			false,
			'finishing',
			'Waiting for confirmation',
		],
		[
			'all sent to one of two',
			send({
				recipients: [sam, ana],
				states: { ...going, 'contact:ana': { kind: 'transferring' } },
				progress: { ...at(10), 'contact:ana': { done: 1, total: 10 } },
				bytesPerSecond: 0,
			}),
			false,
			'moving',
			undefined,
		],
		['a link nobody opened', running('direct'), false, 'asking', undefined],
		['all received', receive({ done: 10 }), false, 'finishing', 'Saving…'],
		[
			'an empty file received',
			receive({ done: 0, total: 0 }),
			false,
			'finishing',
			'Saving…',
		],
		[
			'the sender paused',
			receive({ states: { 'contact:sam': { kind: 'waiting' } } }),
			false,
			'asking',
			'Paused, waiting for the sender',
		],
		[
			'names to choose about',
			receive({ done: 10 }),
			true,
			'asking',
			'Waiting for you to choose about the names',
		],
		[
			'asked to stop, whatever it was doing',
			receive({ done: 10, cancelling: true }),
			true,
			'stopping',
			'Cancellation requested',
		],
	])('%s', (_, view, choosing, stage, status) => {
		expect(runningStage(view, choosing)).toEqual({ stage, status })
	})
})

describe('timeLeft', () => {
	it('rounds up to a readable step', () => {
		expect(timeLeft(0.2)).toBe('about 5 s left')
		expect(timeLeft(37)).toBe('about 40 s left')
		expect(timeLeft(55.5)).toBe('about 1 min left')
		expect(timeLeft(61)).toBe('about 2 min left')
		expect(timeLeft(3601)).toBe('about 2 hours left')
		expect(timeLeft(3600)).toBe('about 1 hour left')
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
		overBluetooth: false,
		holds: false,
		holdsForContacts: false,
		canHold: false,
		face: null,
		faceSynced: false,
		faceWaiting: false,
		protocol: 1,
		appVersion: null,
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
		person: 'a',
		others: [],
		reach: ['a'],
		handTo: false,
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

	it('shows a contact as there when only Bluetooth reaches it', () => {
		const away = { ...contact, online: false }
		expect(toFace(away).presence).toBe('offline')
		expect(toFace({ ...away, overBluetooth: true }).presence).toBe('online')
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

describe('requestLinkName', () => {
	it('reads the name a request link carries, and nothing from a broken one', () => {
		// "Sámi" in base64url, without padding.
		const link = 'https://usewaft.app/request#abc.token.U8OhbWk'
		expect(requestLinkName(link)).toBe('Sámi')
		expect(requestLinkName('https://usewaft.app/request#abc.token')).toBeNull()
		expect(
			requestLinkName('https://usewaft.app/request#abc.token.%%%')
		).toBeNull()
	})
})

// The older-version hint (#446) compares peers with this build's level.
it('PROTOCOL_VERSION matches the core', () => {
	const profile = readFileSync('crates/waft-core/src/waft_profile.rs', 'utf8')
	expect(profile).toContain(
		`const PROTOCOL_VERSION: u16 = ${PROTOCOL_VERSION};`
	)
})

describe('androidFolderOf', () => {
	it('finds the folder a saved file is in, and none for a folder', () => {
		const downloads = 'content://media/external/downloads'
		const tree = 'content://com.android.externalstorage.documents/tree/a%3AW'
		expect(androidFolderOf(`${downloads}/42`)).toBe(downloads)
		expect(androidFolderOf(`${tree}/document/a%3AW%2Fb.mp4`)).toBe(tree)
		expect(androidFolderOf(downloads)).toBeUndefined()
		expect(androidFolderOf(tree)).toBeUndefined()
		// Android 9 and older open the Downloads app either way.
		expect(androidFolderOf('file:///sdcard/Download/a.txt')).toBeUndefined()
	})
})
