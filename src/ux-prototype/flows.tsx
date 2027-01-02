/**
 * Dev-only UX prototype: every job and state of the Contacts design
 * (docs/ux/contacts-design.md), built from real layout/section/ui pieces with sample data.
 */
import {
	CaretRightIcon,
	FileIcon,
	FolderSimpleIcon,
	ImageIcon,
	LinkIcon,
	QrCodeIcon,
	WifiHighIcon,
} from '@phosphor-icons/react'
import {
	type ComponentProps,
	type ReactNode,
	useEffect,
	useRef,
	useState,
} from 'react'
import { NavCounts } from '@/components/layouts/AppNav'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { TextMorph } from '@/components/motion/text-morph'
import {
	AllowAppForm,
	AppAccessSettings,
	AppLink,
	AppsMaySend,
} from '@/components/sections/AppAccess'
import { BrowserLinkNotes } from '@/components/sections/BrowserLinkNotes'
import { CodeCompare } from '@/components/sections/CodeCompare'
import {
	type Contact,
	ContactFace,
	LandedFace,
} from '@/components/sections/ContactFace'
import { ContactList } from '@/components/sections/ContactList'
import { CoreFailed, CoreLoading } from '@/components/sections/CoreBoot'
import { DevicesMap } from '@/components/sections/DevicesMap'
import {
	AcceptedDropFolders,
	DropFolderSection,
} from '@/components/sections/DropFolderSection'
import { DropTarget } from '@/components/sections/DropTarget'
import { AnimalGrid } from '@/components/sections/FacePicker'
import { FaceRow } from '@/components/sections/FaceRow'
import { HistoryList } from '@/components/sections/HistoryList'
import { HoldingForOthers } from '@/components/sections/HoldingForOthers'
import { HoldSends } from '@/components/sections/HoldSends'
import {
	DeclinedOffer,
	IncomingRequestDetails,
} from '@/components/sections/IncomingRequestSheet'
import { LogText } from '@/components/sections/LogSheet'
import { MenuPanel } from '@/components/sections/MenuPanel'
import { RecipientProgress } from '@/components/sections/RecipientProgress'
import { type Item, SelectionCard } from '@/components/sections/SelectionCard'
import { SendRoute } from '@/components/sections/SendRoute'
import { SettingsList } from '@/components/sections/SettingsList'
import { ShareLink } from '@/components/sections/ShareLink'
import { SheetPreview } from '@/components/sections/SheetPreview'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Appearance } from '@/components/sections/settings/Appearance'
import { Developer } from '@/components/sections/settings/Developer'
import { NotificationPreview } from '@/components/sections/settings/NotificationPreview'
import { RelayList } from '@/components/sections/settings/RelayList'
import { TransferProgress } from '@/components/sections/TransferSheet'
import { UndoSend } from '@/components/sections/UndoSend'
import { VersionRow } from '@/components/sections/VersionRow'
import { Waiting } from '@/components/sections/Waiting'
import { WaitingToSend } from '@/components/sections/WaitingToSend'
import { WhatsNewList } from '@/components/sections/WhatsNewList'
import {
	SenderProvider,
	useSenderContext,
} from '@/components/sender/SenderProvider'
import { Button, buttonVariants } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
	type Contact as CoreContact,
	CoreProvider,
	type Delivery,
	type HistoryEntry,
	type Holding,
	type OutboxEntry,
	type Recipient,
	type TransferStatus,
	TransfersProvider,
	type TransferView,
	type WaftClient,
} from '@/core'
import type { CoreEvent, UpdateInfo } from '@/core/types'
import { t } from '@/i18n'
import { withActivity } from '@/lib/activity-fixture'
import { animals } from '@/lib/animals'
import { olderVersion, PROTOCOL_VERSION, toFace } from '@/lib/format'
import { panelPeople } from '@/lib/panel'
import type { ReleaseNotes } from '@/lib/release-notes'
import { outboxRoute } from '@/lib/send-lifecycle'
import { ContactDetailPage, ContactsPage } from '@/routes/contacts'
import { DevicesPage } from '@/routes/devices'
import { HistoryPage } from '@/routes/history'
import { HoldingPage } from '@/routes/holding'
import { MePage } from '@/routes/me'
import { ReceivePage } from '@/routes/receive'
import { SendPage } from '@/routes/send'
import { SettingsPage } from '@/routes/settings'

export interface State {
	id: string
	label: string
	screen: ReactNode
}
export interface Flow {
	id: string
	title: string
	quote: string
	/** What the person needs to know → the one primary action → recovery, per decision. */
	decisions: [string, string, string][]
	counts: { today: string; proposed: string }
	gaps: string[]
	states: State[]
}

// ---------- sample data ----------
const device = (id: string, extra: Partial<CoreContact> = {}): CoreContact => ({
	id,
	name: id,
	kind: 'person',
	acceptedDropFolders: [],
	saveDir: null,
	blocked: false,
	pairedAtMs: 0,
	overBluetooth: false,
	seals: true,
	holds: false,
	holdsForContacts: false,
	canHold: false,
	protocol: PROTOCOL_VERSION,
	appVersion: null,
	face: null,
	faceSynced: false,
	faceWaiting: false,
	online: true,
	lastSeenMs: null,
	photo: null,
	deviceKind: 'phone',
	renamed: false,
	ownName: id,
	favorite: false,
	myDeviceRequest: null,
	devices: [],
	route: 'direct',
	person: id,
	others: [],
	reach: [id],
	handTo: false,
	...extra,
})
const sarasLaptop = {
	id: 'sara-laptop',
	name: 'Sara’s laptop',
	deviceKind: 'computer' as const,
	holds: true,
}
const face = (slug: string) => animals.find((animal) => animal.id === slug)?.url
const sampleDevices: CoreContact[] = [
	device('Pixel 8', { photo: face('fox'), kind: 'myDevice' }),
	device('Office PC', {
		photo: face('bear'),
		kind: 'myDevice',
		deviceKind: 'computer',
		route: 'relay',
	}),
	device('iPad', {
		photo: face('octopus'),
		kind: 'myDevice',
		deviceKind: 'tablet',
		online: false,
		route: null,
	}),
	device('Sara', {
		photo: face('red-panda'),
		devices: [sarasLaptop],
		others: [sarasLaptop],
	}),
	device('Omar', { photo: face('tiger'), route: 'relay' }),
	device('Mum', {
		photo: face('rabbit'),
		online: false,
		route: null,
		deviceKind: 'tablet',
	}),
]
/** My iPad, seen two days ago, still on an older Waft (#446). */
const olderIpad = device('iPad', {
	kind: 'myDevice',
	deviceKind: 'tablet',
	online: false,
	route: null,
	protocol: 0,
	appVersion: '0.10.0',
	lastSeenMs: Date.now() - 2 * 86_400_000,
})
/** Office PC keeps a send for Mum's offline tablet. */
const heldDevices = sampleDevices.map((c) =>
	c.id === 'Office PC'
		? { ...c, holds: true, route: 'direct' as const, handTo: true }
		: c.id === 'Mum'
			? { ...c, lastSeenMs: Date.now() - 3 * 3_600_000 }
			: c
)
const heldSend: OutboxEntry = {
	id: 'held-1',
	contact: 'Mum',
	items: [1, 2, 3, 4].map((n) => ({
		name: `IMG_204${n}.HEIC`,
		size: 12_000_000,
		files: null,
		source: { kind: 'path', path: '' },
	})),
	state: {
		kind: 'held',
		holder: 'Office PC',
		holderName: 'Office PC',
		root: '',
		copies: [],
	},
	createdAtMs: Date.now() - 3 * 3_600_000,
	waitingSinceMs: Date.now() - 3 * 3_600_000,
	note: null,
	dropFolder: null,
	alongside: null,
	wake: 'none',
	filesGone: false,
	notSaved: false,
}
const sendItem = (name: string) => ({
	name,
	size: 2_000_000,
	files: null,
	source: { kind: 'path' as const, path: '' },
})
const waitingSend = (
	id: string,
	contact: string,
	state: OutboxEntry['state'],
	extra: Partial<OutboxEntry> = {}
): OutboxEntry => ({
	...heldSend,
	id,
	contact,
	items: [sendItem(`${id}.pdf`)],
	state,
	...extra,
})
const officePc = { holder: 'Office PC', holderName: 'Office PC' }
/** One of each state History's Waiting to send shows, plus a standby copy it leaves out. */
const waitingSample: OutboxEntry[] = [
	waitingSend('report', 'Lina', { kind: 'queued' }, { wake: 'waking' }),
	waitingSend('slides', 'Omar', {
		kind: 'copying',
		...officePc,
		done: 42,
		total: 100,
	}),
	{
		...heldSend,
		state: {
			kind: 'held',
			...officePc,
			root: '',
			copies: [{ holder: 'Laptop', holderName: 'Laptop' }],
		},
	},
	waitingSend('lease', 'Omar', {
		kind: 'held',
		holder: 'sam-pc',
		holderName: 'Sam’s PC',
		root: '',
		copies: [],
	}),
	waitingSend('invoice', 'Omar', { kind: 'stale' }),
	waitingSend('trip', 'Lina', { kind: 'stale' }, { filesGone: true }),
	waitingSend('full', 'Omar', { kind: 'stale' }, { notSaved: true }),
	waitingSend('beside', 'Omar', { kind: 'queued' }, { alongside: 't1' }),
]
const waitingContacts = [
	...heldDevices,
	device('Lina', { online: false, route: null }),
]
const waitingClient = {
	onEvent: () => () => {},
	listOutbox: async () => waitingSample,
	listContacts: async () => waitingContacts,
	getSettings: async () => ({}),
	cancelOutbox: async () => {},
	keepOutbox: async () => {},
	handToHolder: async () => {},
} as unknown as WaftClient
const GB = 2 ** 30
const MB = 2 ** 20
/** A link receive the core is running, for the real Receive and History screens (#490). */
const linkReceive = (more: Partial<TransferStatus> = {}): TransferStatus => ({
	id: 'r1',
	direction: 'receive',
	items: [{ name: 'Holiday 2026.mov', size: 200 * MB }],
	recipients: [{ kind: 'link' }],
	done: 60 * MB,
	total: 200 * MB,
	states: {},
	results: {},
	progress: {},
	routes: {},
	route: null,
	link: null,
	linkExpiresAtMs: null,
	wormholeCode: null,
	cancelling: false,
	outcome: null,
	...more,
})
/** A link receive that ends once the screen follows it, as `savedTo` says. */
const receivedClient = (savedTo: string | null) => {
	const running = linkReceive()
	const status: TransferStatus = {
		...running,
		done: running.total,
		outcome: { kind: 'completed' },
	}
	return {
		...receivingClient(running),
		onEvent: (listener: (event: CoreEvent) => void) => {
			const timer = setTimeout(
				() => listener({ kind: 'transfers', data: [status] }),
				100
			)
			return () => clearTimeout(timer)
		},
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => [{ id: running.id, savedTo }],
	} as unknown as WaftClient
}
const receivedScreen = (savedTo: string | null) => (
	<CoreProvider client={withActivity(receivedClient(savedTo))}>
		<TransfersProvider>
			<SenderProvider>
				<ReceivePage />
			</SenderProvider>
		</TransfersProvider>
	</CoreProvider>
)
const receivingClient = (transfer?: TransferStatus) =>
	({
		onEvent: () => () => {},
		onExternalItems: () => () => {},
		takeExternalItems: async () => [],
		listTransfers: async () => (transfer ? [transfer] : []),
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => [],
		listContacts: async () => [],
		listNearby: async () => [],
		listOutbox: async () => [],
		getSettings: async () => ({ downloadDir: { kind: 'default' } }),
		requestLink: async () => null,
		holding: async () => ({ available: false, items: [] }),
	}) as unknown as WaftClient
/** Who else a send's heading doesn't count, as Send shows it. */
const othersLine = (text: string) => (
	<p role="status" className="-mt-2 text-muted-foreground text-sm">
		{text}
	</p>
)
/** One send of each kind of end, for the real History screen (#584). */
const outcomesClient = () => {
	const send = (
		id: string,
		results: HistoryEntry['results'],
		missed = false
	): HistoryEntry => {
		const recipients = Object.keys(results).map(
			(key): Recipient => ({
				kind: 'contact',
				id: key.slice('contact:'.length),
			})
		)
		const ends = Object.values(results).map((r) => r?.delivery ?? '')
		const failed = (i: number) => ['failed', 'partial'].includes(ends[i] ?? '')
		const missing = recipients.filter(
			(_, i) => missed && ends[i] !== 'delivered'
		)
		const queued: HistoryEntry['queued'] = results['contact:Mum']
			? [
					[{ kind: 'contact', id: 'Mum' }, heldSend.id],
					[{ kind: 'contact', id: 'omar' }, 'menu'],
				]
			: []
		return {
			id,
			direction: 'send',
			items: [{ name: `${id}.pdf`, size: MB }],
			recipients,
			route: null,
			outcome: { kind: 'completed' },
			startedAtMs: Date.UTC(2026, 11, 12, 9),
			finishedAtMs: Date.UTC(2026, 11, 12, 9),
			sources: [
				{ name: id, size: MB, files: null, source: { kind: 'path', path: id } },
			],
			savedTo: null,
			peerName: 'Sara',
			missed: missing,
			sendAgainTo: recipients,
			unverified: false,
			alreadyHere: false,
			needsAttention: ['partial', 'unconfirmed', 'noAnswer'].includes(
				results['contact:sara']?.delivery ?? ''
			),
			results,
			retries: {
				to: recipients.filter((_, i) => failed(i)),
				running: [],
				rows: [],
			},
			queued,
			// What the core would say for these ends.
			next: Object.fromEntries(
				Object.keys(results).flatMap(
					(key, i): [string, HistoryEntry['next'][string]][] => {
						const to = recipients[i]
						if (failed(i)) return [[key, 'retryFailed']]
						if (ends[i] === 'unconfirmed') return [[key, 'check']]
						return to && missing.includes(to) ? [[key, 'sendAgain']] : []
					}
				)
			),
			standsFor: [id, ...queued.map(([, entry]) => entry)],
		}
	}
	const all = (delivery: Delivery) => ({ delivery, items: null })
	// What a browser received: saved into its folder, or only handed on (#586).
	const receive = (id: string, savedTo: string | null): HistoryEntry => ({
		...send(id, { 'contact:sara': all(savedTo ? 'delivered' : 'received') }),
		direction: 'receive',
		sources: [],
		savedTo,
		next: {},
	})
	// One of each end in one send: only those it failed for are retried (#593).
	const mixed = send(
		'Agenda',
		{
			'contact:Sara': all('delivered'),
			'contact:Pixel 8': all('failed'),
			'contact:Office PC': all('failed'),
			'contact:iPad': all('unconfirmed'),
			'contact:Omar': all('declined'),
		},
		true
	)
	return {
		...receivingClient(linkReceive()),
		listTransfers: async () => [],
		listContacts: async () => heldDevices,
		listOutbox: async () => [
			heldSend,
			waitingSend('menu', 'Omar', { kind: 'queued' }),
		],
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => [
			receive('Recipe', 'Photos'),
			receive('Tickets', null),
			send('Invoice', { 'contact:sara': all('delivered') }),
			send('Menu', {
				'contact:sara': all('delivered'),
				'contact:omar': all('queued'),
				'contact:Mum': all('held'),
			}),
			send('Lease', { 'contact:sara': all('holderSays') }),
			send(
				'Photos',
				{
					'contact:sara': {
						delivery: 'partial',
						items: {
							total: 10,
							delivered: 7,
							skipped: 2,
							failed: 1,
							unconfirmed: 0,
							cancelled: 0,
						},
					},
				},
				true
			),
			send('Report', { 'contact:sara': all('unconfirmed') }, true),
			send('Poster', { 'contact:sara': all('noAnswer') }, true),
			send('Plan', { 'contact:sara': all('received') }),
			mixed,
		],
	} as unknown as WaftClient
}
/** Something in each of History's places (#592). */
const activityClient = () =>
	({
		...outcomesClient(),
		listTransfers: async () => [
			linkReceive({ route: 'direct' }),
			linkReceive({
				id: 'r2',
				items: [{ name: 'Lease 2026.pdf', size: MB }],
				recipients: [{ kind: 'contact', id: 'sara' }],
			}),
		],
		questions: async () => ({
			offers: [],
			pairRequests: [],
			conflicts: [{ transfer: 'r2', names: ['Lease 2026.pdf'] }],
		}),
		listOutbox: async () => [
			heldSend,
			waitingSend('menu', 'Omar', { kind: 'queued' }),
			waitingSend('invoice', 'Omar', { kind: 'stale' }),
		],
		listContacts: async () => [
			...heldDevices,
			{ ...device('Sara'), id: 'sara' },
		],
		dismissAttention: async () => {},
		removeHistory: async () => {},
	}) as unknown as WaftClient
/** Nothing runs, and one offer waits for an answer (#771). */
const putOffClient = () =>
	({
		...activityClient(),
		listTransfers: async () => [],
		listOutbox: async () => [],
		listHistory: async () => [],
		questions: async () => ({
			offers: [
				{
					id: 'later',
					from: 'sara',
					items: [{ name: 'Beach day.mp4', size: 42 * MB }],
					sender: null,
					insteadOf: null,
					dropFolder: null,
					declined: false,
				},
			],
			pairRequests: [],
			conflicts: [],
		}),
	}) as unknown as WaftClient
/** The real screen over a sample core running `transfer`. */
const runningScreen = (transfer: TransferStatus, screen: ReactNode) => (
	<CoreProvider client={withActivity(receivingClient(transfer))}>
		<TransfersProvider>
			<SenderProvider>{screen}</SenderProvider>
		</TransfersProvider>
	</CoreProvider>
)
const heldFor = (
	id: string,
	fromDevice: string,
	forDevice: string,
	size: number,
	copies: string[] = []
) => ({
	id,
	fromDevice,
	forDevice,
	size,
	expiresAtMs: Date.UTC(2026, 11, 14),
	group: 'myDevices' as const,
	copies,
})
/** This desktop keeps two sends for the iPad and one for Sara's laptop. */
const holdingSample: Holding = {
	available: true,
	items: [
		heldFor('h1', 'Pixel 8', 'iPad', 1.2 * GB, ['Office PC']),
		heldFor('h2', 'Pixel 8', 'iPad', 48 * 2 ** 20),
		{
			...heldFor('h3', 'Sara', 'sara-laptop', 140 * 2 ** 20),
			group: 'contacts',
		},
	],
	usedBytes: 1.4 * GB,
	maxLimitBytes: 212 * GB,
	folderMissing: false,
}
const holdingClient = {
	...waitingClient,
	holding: async () => holdingSample,
	// Two waiting sends, so the held ones show without scrolling.
	listOutbox: async () => waitingSample.slice(1, 3),
	getSettings: async () => ({
		holdForMyDevices: true,
		holdTurnedOnBy: 'Pixel 8',
		holdForContacts: true,
		holdRightAway: false,
		holdLimitBytes: 10 * GB,
		holdKeepDays: 7,
		heldDir: null,
	}),
	myDevice: async () => ({
		id: 'me',
		name: 'Studio PC',
		deviceKind: 'computer',
	}),
	patchSettings: async () => ({}),
	dropHeld: async () => {},
} as unknown as WaftClient
const settingsClient = {
	...holdingClient,
	holding: async () => ({ ...holdingSample, available: false, items: [] }),
	permissions: async () => ({
		notifications: 'granted',
		localNetwork: null,
		bluetooth: null,
		pushWake: false,
	}),
	getSettings: async () => ({
		discoverability: 'everyone',
		downloadDir: { kind: 'default' },
		autoAcceptFromMyDevices: true,
		notifications: true,
		notifyAttentionOnly: false,
		notifyPrivate: false,
		sounds: true,
		haptics: true,
		theme: 'system',
		accent: 'periwinkle',
		deviceColors: false,
		relays: ['https://relay.example.org/'],
	}),
} as unknown as WaftClient
/** Programs the owner let in (ADR 0019). */
const appsClient = {
	...holdingClient,
	listAppTokens: async () => [
		{
			id: '1',
			label: 'Backup script',
			access: { kind: 'send', folder: 'D:\\Backups' },
			ask: false,
			createdAtMs: 0,
			expiresAtMs: null,
			maxUses: null,
			uses: 0,
		},
		{
			id: '2',
			label: 'Photo frame in the living room',
			access: {
				kind: 'fetch',
				path: 'C:\\Users\\Sam\\Pictures\\Holiday 2026',
			},
			ask: false,
			createdAtMs: 0,
			expiresAtMs: Date.UTC(2030, 5, 1),
			maxUses: null,
			uses: 0,
		},
		{
			id: '3',
			label: 'Research agent',
			access: { kind: 'send', folder: null },
			ask: true,
			createdAtMs: 0,
			expiresAtMs: Date.UTC(2030, 5, 1),
			maxUses: 1,
			uses: 1,
		},
	],
} as unknown as WaftClient
/** A desktop with linked devices where nothing holds yet (#570). */
const idleHoldingClient = {
	...holdingClient,
	listContacts: async () => sampleDevices,
	holding: async () => ({ ...holdingSample, items: [], usedBytes: 0 }),
	getSettings: async () => ({
		holdForMyDevices: false,
		holdForContacts: false,
		holdTurnedOnBy: null,
		holdKeepDays: 7,
		holdLimitBytes: 10 * GB,
	}),
} as unknown as WaftClient

/** Each of my devices with its own face (#567). */
const facePhone = device('Pixel 8', {
	kind: 'myDevice',
	photo: face('fox'),
	faceSynced: true,
})
const faceDevices = [
	facePhone,
	device('iPad', {
		kind: 'myDevice',
		deviceKind: 'tablet',
		online: false,
		lastSeenMs: Date.now() - 2 * 3_600_000,
		photo: face('octopus'),
		faceSynced: true,
		faceWaiting: true,
	}),
]
const faceClient = (sameFace: boolean) =>
	({
		...idleHoldingClient,
		listContacts: async () => faceDevices,
		listDropFolders: async () => [],
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		getSettings: async () => ({
			...(await idleHoldingClient.getSettings()),
			photo: face('owl'),
			face: null,
			sameFace,
		}),
	}) as unknown as WaftClient

const homeScreen = (screen: ReactNode, contacts = sampleDevices) => (
	<CoreProvider
		client={withActivity({
			...settingsClient,
			...receivingClient(),
			listContacts: async () => contacts,
			listDropFolders: async () => [],
			pickFiles: async () =>
				['IMG_2041.HEIC', 'kids-beach.mov', 'tickets.pdf'].map(sendItem),
		})}
	>
		<TransfersProvider>
			<SenderProvider>{screen}</SenderProvider>
		</TransfersProvider>
	</CoreProvider>
)
/** The real Send screen with files in hand, asking who gets them (#910). */
function AskWho() {
	const { items, pickFiles } = useSenderContext()
	const pick = useRef(pickFiles)
	useEffect(() => void pick.current(), [])
	return items.length ? <SendPage /> : null
}
const manyPeople = [
	...sampleDevices,
	...[
		['Lina', 'owl'],
		['Yusuf', 'lion'],
		['Grandma', 'koala'],
		['Alexandra Papadopoulos', 'panda'],
		['Noor', 'penguin'],
		['Ben', 'fox'],
		['Hana', 'rabbit'],
		['Theo', 'bear'],
		['Priya', 'tiger'],
	].map(([name, animal], i) =>
		device(name, { photo: face(animal), online: i % 3 !== 2 })
	),
]
const me: Contact = { name: 'Ayoub', device: 'MacBook', presence: 'mine' }
const myPhone: Contact = {
	name: 'Ayoub',
	device: 'Pixel 8',
	presence: 'online',
}
const sara: Contact = { name: 'Sara', device: 'iPhone', presence: 'online' }
const saraLaptop: Contact = {
	name: 'Sara',
	device: 'Laptop',
	presence: 'offline',
}
const omar: Contact = { name: 'Omar', device: 'Galaxy', presence: 'online' }
const mum: Contact = { name: 'Mum', device: 'iPad', presence: 'offline' }
const sam: Contact = { name: 'Sam', device: 'Pixel', presence: 'online' }
const everyone = [myPhone, sara, saraLaptop, omar, mum]

const items: Item[] = [
	{ name: 'Holiday 2026', kind: 'folder', size: '1.2 GB', detail: '214 items' },
	{ name: 'IMG_2041.HEIC', kind: 'image', size: '3.1 MB' },
	{ name: 'kids-beach.mov', kind: 'video', size: '412 MB' },
	{ name: 'tickets.pdf', kind: 'file', size: '220 KB' },
]
/** The same selection as the Sending screen's route source. */
const source = {
	title: '4 items',
	detail: '1.6 GB',
	files: items.map((i) => ({ name: i.name, folder: i.kind === 'folder' })),
}
/** Primary action; its label morphs as the state changes (Send → Sending → Sent). */
const P = (label: string) => (
	<Button size="lg">
		<TextMorph as="span">{label}</TextMorph>
	</Button>
)
const S = (
	label: string,
	variant:
		| 'outline'
		| 'destructive-outline'
		| 'ghost'
		| 'secondary' = 'secondary'
) => (
	<Button size="lg" variant={variant}>
		{label}
	</Button>
)
/** A row's own next step (Send again), named for who it sends to. */
const rowAction = (label: string, ariaLabel: string) => (
	<Button size="sm" aria-label={ariaLabel}>
		{label}
	</Button>
)
/** Mum's row once Office PC takes the send or has it: its route (#846). */
const keptRow = (state: OutboxEntry['state']) => ({
	contact: mum,
	value: 0,
	route: outboxRoute(waitingSend('kept', 'Mum', state), heldDevices, t),
	...(state.kind === 'held'
		? {
				status: 'Arrives when Mum is back online',
				hint: 'You can close Waft.',
				stage: 'held' as const,
			}
		: { status: 'Copying to Office PC… 42%', stage: 'asking' as const }),
})
const heldRow = keptRow(heldSend.state)
// Before the hand-over: two still wait, one is copying, one is held.
const handRows = [
	{
		contact: omar,
		value: 0,
		status: 'Waiting for them to accept',
		stage: 'asking' as const,
	},
	{
		contact: { ...sara, device: 'Pixel 7', presence: 'offline' as const },
		value: 0,
		status: 'Waking Sara’s phone…',
		shimmer: true,
		stage: 'offline' as const,
	},
	heldRow,
]
const url = 'https://usewaft.app/r/k7f2-9qxa-hold'
const sendIdle = (
	<ScreenShell title="Send">
		<FaceRow label="Send to" contacts={everyone} add="Add" />
		<DropTarget />
	</ScreenShell>
)
const addTabs = (active: 'qr' | 'nearby' | 'link') => (
	<div className="flex gap-1 rounded-full bg-muted p-1">
		{(
			[
				['qr', 'My QR', QrCodeIcon],
				['nearby', 'Nearby', WifiHighIcon],
				['link', 'Link', LinkIcon],
			] as const
		).map(([k, label, Icon]) => (
			<button
				key={k}
				type="button"
				aria-pressed={k === active}
				className="flex flex-1 items-center justify-center gap-1.5 rounded-full py-1.5 text-sm text-muted-foreground aria-pressed:bg-background aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-sm"
			>
				<Icon className="size-4" />
				{label}
			</button>
		))}
	</div>
)
const contactsBehind = (
	<ScreenShell title="Contacts" nav="contacts">
		<ContactList
			label="My devices"
			rows={[{ contact: myPhone, status: 'Online' }]}
		/>
	</ScreenShell>
)

/** Mock of an OS menu (Explorer/Finder context menu or tray) listing contact faces. */
const osMenu = (title: string, note: string) => (
	<div className="flex h-full flex-col items-center justify-center gap-4 bg-muted/50 p-6">
		<div className="w-64 rounded-xl border bg-background p-1.5 text-sm shadow-xl">
			<div className="px-2 py-1 text-muted-foreground text-xs">{title}</div>
			{[myPhone, sara, omar].map((c) => (
				<div
					key={c.name + c.device}
					className="flex items-center gap-2 rounded-lg px-2 py-1.5 first:bg-muted"
				>
					<ContactFace contact={c} size={24} showLabel={false} />
					{c.name} · {c.device}
				</div>
			))}
			<div className="mt-1 border-t px-2 pt-1.5 pb-1 text-muted-foreground">
				More contacts…
			</div>
		</div>
		<p className="max-w-xs text-center text-muted-foreground text-xs">{note}</p>
	</div>
)
const sendWithUndo = (
	<ScreenShell title="Send">
		<FaceRow label="Send to" contacts={everyone} add="Add" />
		<DropTarget compact />
		<div className="mt-auto">
			<UndoSend contact={sara} what="3 photos" secondsLeft={4} />
		</div>
	</ScreenShell>
)

function AnimalPreview() {
	const [selected, setChoice] = useState(animals.find((a) => a.id === 'lion'))
	return (
		<SheetPreview title="Choose an animal" behind={sendIdle}>
			<div className="overflow-y-auto p-2">
				<AnimalGrid selected={selected} setChoice={setChoice} />
			</div>
		</SheetPreview>
	)
}

function AnimalSizes() {
	return (
		<div className="h-full overflow-y-auto p-4">
			{[32, 64].map((size) => (
				<div key={size} className="mb-4 flex flex-wrap gap-3">
					{animals.flatMap(({ id, url }) =>
						(['offline', 'online'] as const).map((presence) => (
							<ContactFace
								key={id + presence}
								contact={{ name: id, photo: url, presence }}
								selected={presence === 'online'}
								size={size}
								showLabel={false}
							/>
						))
					)}
				</div>
			))}
		</div>
	)
}

// ---------- flows ----------
// ---------- What's new (real notes from v0.10.0-rc.1…rc.4) ----------
const releaseNotes: ReleaseNotes[] = [
	{
		version: '0.10.0-rc.4',
		date: new Date('2026-12-07T12:00'),
		prerelease: true,
		notes: [
			"Send a file to someone with a link before you've paired, and pick your name the first time you open Waft.",
			'On Android, a live notification shows a send’s progress after you leave the app.',
			'Tap **Check now** in Settings → About, or run `winget upgrade`. See [every release](https://usewaft.app/whats-new).',
			'The About and privacy links open in your browser, and a held send that was delivered now leaves the Outbox.',
		],
		fixes: [
			'Received files stay safe if you cancel a save.',
			'Cancelling a held send now always works.',
		],
	},
	{
		version: '0.10.0-rc.3',
		date: new Date('2026-12-07T12:00'),
		prerelease: true,
		notes: [
			'Waft now updates itself on every platform: it downloads in the background and installs while you’re not using it.',
			'Sounds and phone haptics for sends, pairing and alerts, each with its own switch.',
			'Take files out of a send before you send it, and see time left while a send runs.',
			'Your Waftling is now a 3D vinyl toy that acts out its mood.',
		],
		fixes: [],
	},
	{
		version: '0.10.0-rc.2',
		date: new Date('2026-12-07T12:00'),
		prerelease: true,
		notes: [
			'A new Devices map: your devices and contacts circle this one, closer when the link is faster. Tap one to see how it is connected and send to it.',
			'See where a send is waiting: the map draws its route from the device keeping it to the person it is for, and you can cancel it there.',
		],
		fixes: [],
	},
]
const allReleases = (
	<a
		href="https://usewaft.app/whats-new"
		className="self-start text-muted-foreground text-sm underline decoration-muted-foreground/40 underline-offset-4"
	>
		All releases on usewaft.app
	</a>
)
const whatsNewSheet = (body: ReactNode) => (
	<SheetPreview title="What’s new" behind={sendIdle}>
		<div className="-mx-5 min-h-0 flex-1 overflow-y-auto px-5">{body}</div>
		<div className="flex flex-col gap-3 *:rounded-full">{P('Done')}</div>
	</SheetPreview>
)
const aboutGroup = (
	<section className="flex flex-col gap-2">
		<h2 className="font-medium text-muted-foreground text-xs uppercase tracking-wide">
			About
		</h2>
		<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
			<VersionRow
				version="0.10.0-rc.4"
				update={{ version: '0.10.0-rc.4', available: false } as UpdateInfo}
				automatic
				check="idle"
				installing={false}
				offered
				onCheck={() => {}}
				onApply={() => {}}
			/>
			<button
				type="button"
				className="flex w-full items-center justify-between gap-3 px-4 py-3.5 text-left"
			>
				<span className="min-w-0 flex-1">
					<span className="block font-medium text-sm">What’s new</span>
					<span className="block text-muted-foreground text-xs">
						What changed in this version and the ones before
					</span>
				</span>
				<CaretRightIcon className="size-4 text-muted-foreground" />
			</button>
			<div className="flex items-center justify-between gap-3 px-4 py-3.5">
				<span className="min-w-0 flex-1">
					<span className="block font-medium text-sm">
						Install updates automatically
					</span>
					<span className="block text-muted-foreground text-xs">
						Installs while you’re not using Waft
					</span>
				</span>
				<Switch defaultChecked aria-label="Install updates automatically" />
			</div>
		</div>
	</section>
)
const newer = (state: UpdateInfo['state']) => ({
	update: {
		version: '0.17.0',
		available: true,
		state,
		downloadUrl: null,
		manualOnly: null,
	} as UpdateInfo,
})
const updateSteps: [string, Partial<ComponentProps<typeof VersionRow>>][] = [
	['idle', {}],
	['checking', { check: 'checking' }],
	[
		'up to date',
		{
			check: 'done',
			update: { version: '0.16.1', available: false } as UpdateInfo,
		},
	],
	['no answer', { check: 'failed' }],
	['available', newer(null)],
	['downloading', newer({ kind: 'downloading', percent: 7 })],
	['almost there', newer({ kind: 'downloading', percent: 100 })],
	['ready', newer({ kind: 'ready' })],
]
const updateStepsScreen = (android: boolean) => (
	<ScreenShell title="Settings" nav="settings">
		<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
			{updateSteps.map(([step, props]) => (
				<div key={step} data-steady={`update: ${step}`}>
					<VersionRow
						version="0.16.1"
						update={null}
						automatic={!android}
						check="idle"
						installing={false}
						offered
						android={android}
						onCheck={() => {}}
						onApply={() => {}}
						{...props}
					/>
				</div>
			))}
		</div>
	</ScreenShell>
)
const sampleLog = `Waft 0.17.0 on android (aarch64)
2026-12-24 9:55:01.8 -05:00:00 INFO  waft_lib: started as device <key>
2026-12-24 9:55:03.1 -05:00:00 INFO  waft_lib::updater: couldn't check for updates: error sending request
2026-12-24 9:56:40.2 -05:00:00 WARN  waft_core::faces: couldn't save this device's animal: <path>
2026-12-24 9:57:12.4 -05:00:00 WARN  iroh::protocol: Ignoring connection: accepting failed
  (repeated 12 more times)`
const shareLogSheet = (
	state: string,
	props: ComponentProps<typeof LogText>,
	action = 'Share'
) => (
	<SheetPreview title="Share log" behind={sendIdle}>
		<p className="text-muted-foreground text-sm">
			This is all that gets shared. File paths, keys and addresses are left out.
		</p>
		<div data-steady={`log: ${state}`} className="flex min-h-0 flex-col">
			<LogText {...props} />
		</div>
		<div className="flex gap-2 *:flex-1 *:rounded-full">
			{S('Close')}
			<Button size="lg" disabled={props.log === null}>
				{action}
			</Button>
		</div>
	</SheetPreview>
)
const shareLogStates: Flow['states'] = [
	{
		id: 'share-log',
		label: 'Share log (Android)',
		screen: shareLogSheet('shown', { log: sampleLog }),
	},
	{
		id: 'share-log-desktop',
		label: 'Share log (computer)',
		screen: shareLogSheet('copy', { log: sampleLog }, 'Copy'),
	},
	{
		id: 'share-log-reading',
		label: 'Share log, being read',
		screen: shareLogSheet('reading', { log: null }),
	},
	{
		id: 'share-log-unreadable',
		label: 'Share log, couldn’t read it',
		screen: shareLogSheet('unreadable', {
			log: null,
			problem: "Couldn't read the log. Close this, then open it again.",
		}),
	},
]
const whatsNewFlow: Flow = {
	id: 'whats-new',
	title: 'What’s new',
	quote: 'What did this update change?',
	decisions: [
		[
			'Waft just updated itself to a new version.',
			'Tap What’s new on the toast',
			'Missed it? Settings → About → What’s new.',
		],
		[
			'What this version added, then what earlier ones did.',
			'Done',
			'All releases on usewaft.app for anything older.',
		],
	],
	counts: {
		today: 'Toast opens usewaft.app in the browser; gone after 10 s.',
		proposed: 'Toast and Settings open a sheet in the app.',
	},
	gaps: [
		'Notes are fetched from GitHub releases when the sheet opens: offline shows a link instead.',
		'Stable users see stable releases only; preview users see the previews too.',
	],
	states: [
		{
			id: 'toast',
			label: 'After an update (toast, 10 s)',
			screen: (
				<div className="relative h-full">
					{sendIdle}
					<div className="absolute inset-x-3 top-3 flex items-center justify-between gap-2 rounded-lg border bg-popover px-3.5 py-3 text-popover-foreground text-sm shadow-lg/5 @3xl:inset-x-auto @3xl:left-1/2 @3xl:w-80 @3xl:-translate-x-1/2">
						<span className="font-medium">Waft updated to 0.10.0-rc.4</span>
						<span className={buttonVariants({ size: 'xs' })}>What’s new</span>
					</div>
				</div>
			),
		},
		{
			id: 'sheet',
			label: 'Sheet',
			screen: whatsNewSheet(
				<div className="flex flex-col gap-6 pb-1">
					<WhatsNewList releases={releaseNotes} current="0.10.0-rc.4" />
					{allReleases}
				</div>
			),
		},
		{
			id: 'settings',
			label: 'Settings → About',
			screen: (
				<ScreenShell title="Settings" nav="settings">
					{aboutGroup}
				</ScreenShell>
			),
		},
		{
			id: 'update-steps-phone',
			label: 'An update on Android, step by step: every row is one size',
			screen: updateStepsScreen(true),
		},
		{
			id: 'update-steps-desktop',
			label: 'An update on a computer, step by step: every row is one size',
			screen: updateStepsScreen(false),
		},
		{
			id: 'loading',
			label: 'Loading',
			screen: whatsNewSheet(
				<div className="flex flex-col gap-3" aria-busy>
					<div className="h-5 w-32 animate-pulse rounded bg-muted" />
					<div className="h-4 w-full animate-pulse rounded bg-muted" />
					<div className="h-4 w-5/6 animate-pulse rounded bg-muted" />
					<div className="h-4 w-4/6 animate-pulse rounded bg-muted" />
				</div>
			),
		},
		{
			id: 'offline',
			label: 'Couldn’t load (offline)',
			screen: whatsNewSheet(
				<div className="flex flex-col gap-3">
					<p className="text-sm">
						Couldn’t load what’s new. Check your connection and try again.
					</p>
					<div className="flex gap-2 *:rounded-full">
						<Button size="sm" variant="outline">
							Try again
						</Button>
						<Button size="sm" variant="ghost">
							Open on the web
						</Button>
					</div>
				</div>
			),
		},
	],
}

/** The Mac menu bar panel, as its own small window under the icon (#747). */
const panelContacts = [
	device('Pixel 8', { kind: 'myDevice', photo: face('fox') }),
	device('Office PC', { kind: 'myDevice', deviceKind: 'computer' }),
	device('Sara', { photo: face('red-panda') }),
	device('Omar', { photo: face('otter') }),
	device('Mum', {
		deviceKind: 'tablet',
		online: false,
		photo: face('koala'),
	}),
]
const panelSend = (
	id: string,
	to: string,
	more: Partial<TransferView>
): TransferView => ({
	...linkReceive({ id }),
	direction: 'send',
	recipients: [{ kind: 'contact', id: to }],
	startedAtMs: 1,
	bytesPerSecond: 0,
	samples: [],
	...more,
})
const panelScreen = (
	more: Partial<Parameters<typeof MenuPanel>[0]> = {},
	{
		contacts = panelContacts,
		transfers = [],
		outbox = [],
	}: {
		contacts?: CoreContact[]
		transfers?: TransferView[]
		outbox?: OutboxEntry[]
	} = {}
) => (
	<div className="h-full bg-(image:--brand-gradient) pt-3">
		<div className="mx-auto w-80 overflow-hidden rounded-2xl border shadow-2xl">
			<MenuPanel
				people={panelPeople({
					contacts,
					transfers: Object.fromEntries(transfers.map((v) => [v.id, v])),
					outbox,
					query: more.query ?? '',
					since: 0,
				})}
				query=""
				anyone={contacts.length > 0}
				onQuery={() => {}}
				onFiles={() => {}}
				onAnswer={() => {}}
				onClipboard={() => {}}
				onStop={() => {}}
				onSettings={() => {}}
				onAdd={() => {}}
				onOpen={() => {}}
				{...more}
			/>
		</div>
	</div>
)

export const flows: Flow[] = [
	{
		id: 'send',
		title: 'Send to contacts',
		quote: 'Put this on my phone / send this to Sara',
		decisions: [
			[
				'Who I can send to, as faces. Online dot, or greyed out when offline.',
				'Tap one or more faces',
				'Tap again to unpick.',
			],
			[
				'What is going (files and folders, total size).',
				'Send to Sara + 1',
				'Edit the selection before sending.',
			],
			[
				'Each recipient’s own progress on their face.',
				'— (Cancel secondary)',
				'Offline recipient → outbox; failed recipient retries alone.',
			],
			['Who has it.', 'Done', 'Outbox lists anyone still waiting.'],
		],
		counts: {
			today:
				'Choose → Start sharing → ticket/QR page → scroll → Send to a device → pick = 4 taps + scroll, one device at a time.',
			proposed:
				'Drop files → tap faces → Send = 2–3 taps, any number of contacts. Share-sheet shortcut: 1 tap.',
		},
		gaps: [
			'Fan-out to several recipients with per-recipient progress (engine).',
			'Does a face row scale past ~12 contacts? (search/recent ordering)',
			'Phone backgrounding mid-send.',
		],
		states: [
			{
				id: 'home',
				label: 'Choose files and recipients',
				screen: homeScreen(<SendPage />),
			},
			{ id: 'idle', label: 'Idle', screen: sendIdle },
			{
				id: 'who',
				label: 'Shared or picked: send to who? (#910)',
				screen: homeScreen(<AskWho />),
			},
			{
				id: 'who-many',
				label: 'Send to who, with 15 people',
				screen: homeScreen(<AskWho />, manyPeople),
			},
			{
				id: 'who-nobody',
				label: 'Send to who, with no contacts yet',
				screen: homeScreen(<AskWho />, []),
			},
			{
				id: 'picked',
				label: 'Files picked, choosing who',
				screen: (
					<ScreenShell
						title="Send to who?"
						action={P('Send to Sara and Ayoub')}
					>
						<SelectionCard
							title={source.title}
							total={source.detail}
							items={items}
							onClear={() => {}}
							onRemove={() => {}}
						/>
						<FaceRow
							large
							contacts={[
								...everyone,
								{
									id: 'nearby-phone',
									name: 'Pixel',
									device: 'Unpaired',
									presence: 'online',
								},
							]}
							selected={['SaraiPhone', 'AyoubPixel 8']}
							add="Add"
						/>
					</ScreenShell>
				),
			},
			{
				id: 'sending',
				label: 'Sending to several',
				screen: (
					<ScreenShell title="Sending" back action={S('Cancel', 'ghost')}>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 72,
									status: '3 of 4 · On local network · 38 MB/s',
									stage: 'moving',
									file: 2,
								},
								{
									contact: sara,
									value: 31,
									status: '2 of 4 · Via relay · 900 KB/s',
									stage: 'moving',
									file: 1,
									relay: true,
								},
								{
									contact: {
										name: 'Amina’s Galaxy S25 Ultra',
										device: 'Unpaired',
										presence: 'online',
									},
									value: 0,
									status: 'Waiting for them to accept',
									stage: 'asking',
								},
							]}
						/>
						<p className="text-center text-muted-foreground text-xs">
							You can leave this screen. Sending keeps going.
						</p>
					</ScreenShell>
				),
			},
			{
				id: 'confirming',
				label: 'All sent, waiting for them to confirm (#587)',
				screen: (
					<ScreenShell title="Sending" back action={S('Cancel', 'ghost')}>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 100,
									status: 'Waiting for confirmation',
									stage: 'finishing',
								},
								{
									contact: sara,
									value: 0,
									status: 'Connecting to Sara…',
									stage: 'asking',
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'cancelling',
				label: 'Cancel pressed, the end not known yet (#587)',
				screen: (
					<ScreenShell
						title="Sending"
						back
						action={
							<Button
								size="lg"
								variant="ghost"
								aria-disabled
								className="aria-disabled:opacity-64"
							>
								Cancel
							</Button>
						}
					>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 100,
									status: 'Delivered',
									tone: 'success',
									stage: 'done',
								},
								{
									contact: sara,
									value: 62,
									status: 'Cancellation requested',
									stage: 'stopping',
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'cancelled-in-part',
				label: 'Cancelled after some was saved (#587)',
				screen: (
					<ScreenShell title="1 of 3 delivered" back action={P('Send more')}>
						{othersLine('1 delivered in part · 1 unconfirmed')}
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 100,
									status: 'Delivered',
									tone: 'success',
									stage: 'done',
								},
								{
									contact: sara,
									value: 62,
									status: '2 of 4 delivered · 2 cancelled',
									tone: 'error',
									stage: 'failed',
									action: rowAction('Send again', 'Send again to Sara'),
								},
								{
									contact: omar,
									value: 80,
									status: 'Delivery unconfirmed',
									hint: "Their device didn't confirm whether it saved this.",
									tone: 'warning',
									stage: 'failed',
									action: rowAction('Check', 'Check delivery with Omar'),
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'copying-to-holder',
				label: 'A holder takes it: the row draws its route (#846)',
				screen: (
					<ScreenShell title="Sending" back action={S('Cancel', 'ghost')}>
						<div data-steady="kept: copying">
							<RecipientProgress
								source={source}
								recipients={[
									keptRow({
										kind: 'copying',
										...officePc,
										done: 42,
										total: 100,
									}),
								]}
							/>
						</div>
					</ScreenShell>
				),
			},
			{
				id: 'kept-by-holder',
				label: 'Kept by a holder: where it is, as a route (#846)',
				screen: (
					<ScreenShell title="Kept by a holder" back action={P('Send more')}>
						<div data-steady="kept: held">
							<RecipientProgress source={source} recipients={[heldRow]} />
						</div>
					</ScreenShell>
				),
			},
			{
				id: 'mixed',
				label: 'One offline, one stalled',
				screen: (
					<ScreenShell
						title="1 of 4 delivered"
						back
						action={
							<>
								{S('Cancel', 'ghost')}
								{P('Retry Omar')}
							</>
						}
					>
						{othersLine('1 waiting · 1 kept by a holder · 1 failed')}
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 100,
									status: 'Delivered',
									tone: 'success',
									stage: 'done',
								},
								{
									contact: omar,
									value: 44,
									status: 'Stopped before it finished',
									tone: 'error',
									stage: 'failed',
								},
								heldRow,
								{
									contact: { ...sara, device: 'Pixel 7', presence: 'offline' },
									value: 0,
									status:
										'Sara’s phone didn’t answer. It sends when Waft opens there.',
									stage: 'offline',
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'hand-to-desktop',
				label: 'Handing the waiting people to my desktop',
				screen: (
					<ScreenShell
						title="Sending"
						back
						action={
							<div className="flex flex-col gap-2">
								<p className="m-0 text-center text-muted-foreground text-xs">
									You can close Waft. Office PC delivers to Omar and Sara when
									they’re online.
								</p>
								<div className="flex flex-col gap-2 *:rounded-full">
									{P('Hand to Office PC')}
									{S('Cancel', 'ghost')}
								</div>
							</div>
						}
					>
						<RecipientProgress source={source} recipients={handRows} />
					</ScreenShell>
				),
			},
			{
				id: 'turn-on-at-desktop',
				label: 'Phone: my desktop could hold it (#571)',
				screen: (
					<ScreenShell
						title="Sending"
						back
						action={
							<div className="flex flex-col gap-2">
								<p className="m-0 text-center text-muted-foreground text-xs">
									Office PC can keep this and deliver it when Sara’s online. It
									will hold your later sends too.
								</p>
								<div className="flex gap-2 *:flex-1 *:rounded-full">
									{S('Send more', 'outline')}
									{P('Let Office PC hold it')}
								</div>
							</div>
						}
					>
						<RecipientProgress
							source={source}
							recipients={handRows.slice(1, 2)}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'declined-send-again',
				label: 'Declined, Send again on the row',
				screen: (
					<ScreenShell title="1 of 3 delivered" back action={P('Send more')}>
						{othersLine('1 declined · 1 failed')}
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: myPhone,
									value: 100,
									status: 'Delivered',
									tone: 'success',
									stage: 'done',
								},
								{
									contact: sara,
									value: 0,
									status: 'Declined',
									tone: 'error',
									stage: 'declined',
									action: rowAction('Send again', 'Send again to Sara'),
								},
								{
									contact: omar,
									value: 44,
									status: 'Stopped before it finished',
									tone: 'error',
									stage: 'failed',
									action: rowAction('Send again', 'Send again to Omar'),
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'no-answer',
				label: 'Nobody answered in time',
				screen: (
					<ScreenShell title="No answer yet" back action={P('Send more')}>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: sara,
									value: 0,
									status: 'No answer yet',
									hint: 'They were asked, but nobody answered in time. Try again when they’re there.',
									tone: 'warning',
									stage: 'declined',
									action: rowAction('Send again', 'Send again to Sara'),
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'files-gone',
				label: 'Sent again: files moved or deleted',
				screen: (
					<ScreenShell title="Sending" back action={S('Cancel', 'ghost')}>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: sara,
									value: 0,
									status: 'Waiting for them to accept',
									hint: "2 files were moved or deleted and weren't sent.",
									stage: 'asking',
								},
								{
									contact: omar,
									value: 0,
									status: 'These files are gone.',
									tone: 'error',
									stage: 'failed',
									action: rowAction(
										'Pick again',
										'Pick the files again for Omar'
									),
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'retry-failed',
				label: 'Retry failed, only for those it failed for (#593)',
				screen: (
					<ScreenShell title="1 of 4 delivered" back action={P('Send more')}>
						{othersLine('2 failed · 1 unconfirmed')}
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: sara,
									value: 100,
									status: 'Delivered',
									tone: 'success',
									stage: 'done',
								},
								...[omar, { name: 'Lee' }].map((contact) => ({
									contact,
									value: 40,
									status: 'Stopped before it finished',
									tone: 'error' as const,
									stage: 'failed' as const,
									action: rowAction(
										'Retry failed',
										`Retry failed for ${contact.name}`
									),
								})),
								{
									contact: { name: 'Kim' },
									value: 100,
									status: 'Delivery unconfirmed',
									hint: "Their device didn't confirm whether it saved this.",
									tone: 'warning',
									stage: 'failed',
									action: rowAction(
										'Check delivery',
										'Check delivery with Kim'
									),
								},
							]}
						/>
						<Button variant="secondary" className="self-center rounded-full">
							Retry failed for 2 devices
						</Button>
					</ScreenShell>
				),
			},
			{
				id: 'not-nearby',
				label: 'Nearby device out of range',
				screen: (
					<ScreenShell title="Couldn't send" back action={P('Send more')}>
						<RecipientProgress
							source={source}
							recipients={[
								{
									contact: { name: 'Lena', device: 'LocalSend' },
									value: 0,
									status: 'Not nearby right now',
									tone: 'error',
									stage: 'failed',
									action: rowAction('Send again', 'Send again to Lena'),
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'done',
				label: 'Done',
				screen: (
					<ScreenShell
						title="Sent"
						back
						action={
							<>
								{S('Send more')}
								{P('Sent ✓')}
							</>
						}
					>
						<div className="flex justify-center gap-6 py-6">
							<ContactFace contact={myPhone} progress={100} tone="success" />
							<ContactFace contact={sara} progress={100} tone="success" />
						</div>
						<p className="text-center text-sm">
							1 folder, 3 files · 1.6 GB delivered to both.
						</p>
					</ScreenShell>
				),
			},
			{
				id: 'refused',
				label: 'Refused (they removed you)',
				screen: (
					<ScreenShell title="Not delivered" back action={P('OK')}>
						<StatusNotice tone="error" title="Not delivered">
							Omar isn’t accepting files from this device.
						</StatusNotice>
						<Button variant="ghost" className="self-center rounded-full">
							Remove Omar from contacts
						</Button>
					</ScreenShell>
				),
			},
			{
				id: 'empty',
				label: 'Empty (no contacts yet)',
				screen: (
					<ScreenShell title="Send">
						<section className="flex flex-col items-center gap-3 py-6 text-center">
							<div className="flex -space-x-3">
								<ContactFace
									contact={{ name: 'You' }}
									size={56}
									showLabel={false}
								/>
								<ContactFace
									contact={{ name: 'Phone' }}
									size={56}
									showLabel={false}
								/>
								<ContactFace
									contact={{ name: 'Friend' }}
									size={56}
									showLabel={false}
								/>
							</div>
							<h2 className="font-semibold text-lg">Send with a tap</h2>
							<p className="max-w-xs text-muted-foreground text-sm">
								Add your other devices or the people you send to most.
							</p>
							<div className="flex gap-2">
								<Button className="rounded-full" variant="secondary">
									Add my device
								</Button>
								<Button className="rounded-full">Add a contact</Button>
							</div>
						</section>
						<DropTarget compact />
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'menu-panel',
		title: 'Mac menu bar panel',
		quote: 'Put this on my phone without opening Waft',
		decisions: [
			[
				'Who I can send to, and who is online now.',
				'Click a person to pick files, or send the clipboard',
				'The X stops a send. A person who is offline gets it later.',
			],
			[
				'Where a dragged file will go: the person lights up.',
				'Drop it',
				'Drop it outside, and nothing is sent.',
			],
		],
		counts: {
			today: 'Open Waft, pick the device, pick the files, Send.',
			proposed: 'Two clicks, or one drop.',
		},
		gaps: [],
		states: [
			{ id: 'people', label: 'Everyone', screen: panelScreen() },
			{
				id: 'busy',
				label: 'Sending, asking, sent and waiting',
				screen: panelScreen(
					{},
					{
						transfers: [
							panelSend('p1', 'Pixel 8', {
								progress: {
									'contact:Pixel 8': { done: 126 * MB, total: 200 * MB },
								},
							}),
							panelSend('p2', 'Sara', {
								states: { 'contact:Sara': { kind: 'waiting' } },
							}),
							panelSend('p4', 'Office PC', { direction: 'receive' }),
							panelSend('p3', 'Omar', {
								items: [{ name: 'Report.pdf', size: MB }],
								outcome: { kind: 'completed' },
							}),
						],
						outbox: [waitingSend('trip', 'Mum', { kind: 'queued' })],
					}
				),
			},
			{
				id: 'drop',
				label: 'Files dragged onto the icon',
				screen: panelScreen({ dropping: { to: 'Sara' } }),
			},
			{
				id: 'preparing',
				label: 'Reading a big file',
				screen: panelScreen({ preparing: 'Office PC' }),
			},
			{
				id: 'secret',
				label: 'The clipboard holds a password',
				screen: panelScreen({
					problem: {
						to: 'Pixel 8',
						text: "What you copied is marked as secret, as password managers do, so Waft won't send it.",
					},
				}),
			},
			{
				id: 'search',
				label: 'Search finds nobody',
				screen: panelScreen({ query: 'Lina' }),
			},
			{
				id: 'nobody',
				label: 'No contacts yet',
				screen: panelScreen({}, { contacts: [] }),
			},
		],
	},
	{
		id: 'fast',
		title: 'Fast paths',
		quote: 'Just send it, I already picked who',
		decisions: [
			[
				'Who and what were chosen outside the app.',
				'— (already sending)',
				'Undo within 5 s.',
			],
			[
				'With nothing picked, a face means "send to them".',
				'Photos / Files / Folder',
				'Close the sheet.',
			],
		],
		counts: {
			today: 'Share shortcut opens the Send screen; another tap to send.',
			proposed:
				'Share-sheet face or right-click → face = 0 taps in the app. Face first = same taps, starts with who.',
		},
		gaps: [
			'Is 5 s long enough to notice a wrong pick?',
			'Explorer/Finder context menu and tray integration (platform work).',
		],
		states: [
			{
				id: 'share-undo',
				label: 'Share sheet → face: sending with Undo',
				screen: sendWithUndo,
			},
			{
				id: 'context-menu',
				label: 'Desktop right-click',
				screen: osMenu(
					'Send with Waft',
					'Right-click files in Explorer or Finder. Picking a face sends straight away, with Undo.'
				),
			},
			{
				id: 'tray',
				label: 'Tray menu',
				screen: osMenu(
					'Waft · send clipboard files to',
					'Recent contacts in the tray or menu bar.'
				),
			},
			{
				id: 'face-first',
				label: 'Face first',
				screen: (
					<SheetPreview title="Send to Sara" behind={sendIdle}>
						<div className="flex justify-center">
							<ContactFace contact={sara} size={64} selected />
						</div>
						<div className="grid grid-cols-3 gap-2">
							{(
								[
									['Photos', ImageIcon],
									['Files', FileIcon],
									['Folder', FolderSimpleIcon],
								] as const
							).map(([label, Icon]) => (
								<button
									key={label}
									type="button"
									className="flex flex-col items-center gap-1.5 rounded-3xl bg-muted/60 py-4 text-sm active:scale-95"
								>
									<Icon weight="fill" className="size-6" />
									{label}
								</button>
							))}
						</div>
					</SheetPreview>
				),
			},
		],
	},
	{
		id: 'link',
		title: 'Send to someone new (link)',
		quote: 'Send this to Sam once',
		decisions: [
			[
				'They are not a contact; a link or QR works anywhere.',
				'Share a link',
				'Add them as a contact instead.',
			],
			[
				'The link, and that Waft must stay open.',
				'Copy link',
				'Closed/expired → new link, same files.',
			],
			[
				'They have it — want them as a contact?',
				'Add Sam as a contact',
				'Not now.',
			],
		],
		counts: {
			today: 'Link, QR and devices crammed on one page.',
			proposed: 'Share a link → Copy = 2 taps; one question per sheet.',
		},
		gaps: ['Do senders keep the app open until the download ends?'],
		states: [
			{
				id: 'sheet',
				label: 'Link sheet',
				screen: (
					<SheetPreview title="Share a link" behind={sendIdle}>
						<ShareLink url={url} note="Keep Waft open until they finish." />
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Stop')}
							{P('Copy link')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'failed',
				label: 'No link: the relay is out of reach (#695)',
				screen: (
					<SheetPreview title="Share" behind={sendIdle}>
						<StatusNotice tone="error" title="Couldn't make a link">
							Network problem: Waft couldn't reach its relay server; check your
							internet connection and any VPN, then try again
						</StatusNotice>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Stop sharing')}
							{P('Create new link')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'progress',
				label: 'Downloaded once, still shared (#585)',
				screen: (
					<ScreenShell
						title="Sending by link"
						action={S('Stop sharing', 'ghost')}
					>
						<RecipientProgress
							recipients={[
								{
									contact: { name: 'Someone with the link' },
									value: 100,
									status: 'Download served',
									tone: 'success',
								},
							]}
						/>
						<ShareLink
							url={url}
							note="The link still works: anyone with it can download until you stop sharing."
						/>
					</ScreenShell>
				),
			},
			{
				id: 'done',
				label: 'Done → add as contact?',
				screen: (
					<SheetPreview title="Downloaded" behind={sendIdle}>
						<p className="text-sm">
							Sam’s Pixel got 1 folder, 3 files. You can close Waft now.
						</p>
						<div className="flex items-center gap-3 rounded-3xl bg-muted/60 p-3">
							<ContactFace contact={sam} size={44} showLabel={false} />
							<span className="flex-1 text-sm">
								Send to Sam with a tap next time?
							</span>
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Not now')}
							{P('Add Sam')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'expired',
				label: 'Expired',
				screen: (
					<ScreenShell title="Link stopped" back action={P('New link')}>
						<StatusNotice tone="error" title="This link no longer works">
							Waft closed before anyone finished. Nothing was sent.
						</StatusNotice>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'add-contact',
		title: 'Add a contact',
		quote: 'Add my wife so I can send her stuff',
		decisions: [
			[
				'Three ways: show my QR, nearby, or a link for far away.',
				'Pick one tab',
				'—',
			],
			['Who wants to add me, with name and face.', 'Accept', 'Decline.'],
			[
				'Same code on both screens (in person).',
				'Codes match',
				'Mismatch cancels, explains.',
			],
			[
				'Added; added-by-link is labelled.',
				'Send something',
				'Remove any time.',
			],
		],
		counts: {
			today: 'Settings → Devices → Pair → confirm on other device.',
			proposed: '+ on face row → QR → they accept = 2 taps each side.',
		},
		gaps: [
			'Do people compare codes or just tap Accept?',
			'Is the “Added by link” label understood?',
		],
		states: [
			{
				id: 'qr',
				label: 'My QR',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('qr')}
						<ShareLink
							url="https://usewaft.app/add/7Q2M-PX4K"
							note="Ask them to scan this with Waft."
						/>
					</SheetPreview>
				),
			},
			{
				id: 'nearby',
				label: 'Nearby',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('nearby')}
						<ContactList
							rows={[
								{
									contact: { name: 'iPhone (unknown)' },
									status: 'On this Wi-Fi',
									trailing: (
										<Button size="sm" className="rounded-full">
											Add
										</Button>
									),
								},
								{
									contact: { name: 'DESKTOP-4KQ' },
									status: 'On this Wi-Fi',
									trailing: (
										<Button
											size="sm"
											variant="secondary"
											className="rounded-full"
										>
											Add
										</Button>
									),
								},
							]}
						/>
						<p className="text-muted-foreground text-xs">
							Names and photos appear after you’re connected.
						</p>
					</SheetPreview>
				),
			},
			{
				id: 'nearby-bluetooth',
				label: 'Nearby: found over Bluetooth',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('nearby')}
						<ContactList
							rows={[
								{
									contact: { name: 'Bravo', device: 'Phone' },
									status: t('contacts.add.overBluetooth'),
								},
							]}
						/>
						<p className="text-muted-foreground text-xs">
							{t('contacts.add.bluetoothNote')}
						</p>
					</SheetPreview>
				),
			},
			{
				id: 'nearby-bluetooth-empty',
				label: 'Nearby: no phones found over Bluetooth',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('nearby')}
						<p className="text-muted-foreground text-sm">
							{t('contacts.add.bluetoothEmpty')}
						</p>
						<Button variant="ghost" className="rounded-full">
							{t('offline.open')}
						</Button>
					</SheetPreview>
				),
			},
			{
				id: 'nearby-scanning',
				label: 'Nearby: first scan',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('nearby')}
						<Waiting title={t('contacts.add.nearbyScanning')} />
					</SheetPreview>
				),
			},
			{
				id: 'link',
				label: 'Link (far away)',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						{addTabs('link')}
						<ShareLink
							url="https://usewaft.app/add/QX8D-22LM"
							note="Works once, for 10 minutes. Send it in any chat."
						/>
					</SheetPreview>
				),
			},
			{
				id: 'request',
				label: 'Request (their side)',
				screen: (
					<SheetPreview title="New contact" behind={sendIdle}>
						<div className="flex flex-col items-center gap-2 py-2 text-center">
							<ContactFace contact={me} size={80} showLabel={false} />
							<div className="font-semibold">Ayoub wants to add you</div>
							<div className="text-muted-foreground text-sm">
								MacBook · added by link
							</div>
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'verify',
				label: 'Check the code (in person)',
				screen: (
					<SheetPreview title="Check the code" behind={sendIdle}>
						<CodeCompare
							code="482913"
							hint="Sara’s screen should show the same code."
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Cancel')}
							{P('Codes match')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'waiting',
				label: 'Waiting for them',
				screen: (
					<SheetPreview title="Add a contact" behind={sendIdle}>
						<Waiting title="Waiting for Sara to accept…">
							She’ll see your name and photo.
						</Waiting>
						{S('Cancel', 'ghost')}
					</SheetPreview>
				),
			},
			{
				id: 'added',
				label: 'Added',
				screen: (
					<SheetPreview title="Sara added" behind={sendIdle}>
						<div className="flex flex-col items-center gap-2 py-2">
							<LandedFace contact={sara} size={80} />
						</div>
						<SettingsList
							rows={[
								{
									kind: 'toggle',
									label: 'Accept files from Sara without asking',
									on: false,
								},
							]}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{P('Send something to Sara')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'failed',
				label: 'Failed',
				screen: (
					<SheetPreview title="Not added" behind={sendIdle}>
						<StatusNotice tone="error" title="The codes didn’t match">
							Nothing was saved. Another device nearby may have answered.
						</StatusNotice>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Use a link')}
							{P('Try again')}
						</div>
					</SheetPreview>
				),
			},
		],
	},
	{
		id: 'add-device',
		title: 'Add my device',
		quote: 'Put my laptop and phone together',
		decisions: [
			['My profile: name, photo, my devices.', 'Add device', '—'],
			['Scan this from the other device.', 'Scan', 'Use a link if no camera.'],
			[
				'It’s mine: auto-accept on.',
				'Done',
				'Turn auto-accept off per device.',
			],
		],
		counts: {
			today: 'Same flow as anyone else; no notion of “mine”.',
			proposed: 'Profile → Add device → scan = 2 taps.',
		},
		gaps: ['Profile sync between own devices (engine).'],
		states: [
			{
				id: 'profile',
				label: 'My profile',
				screen: (
					<ScreenShell title="Me" back nav="contacts" action={P('Add device')}>
						<div className="flex flex-col items-center gap-2 py-2">
							<ContactFace contact={me} size={88} showLabel={false} />
							<div className="font-semibold text-lg">Ayoub</div>
							<Button size="xs" variant="ghost" className="rounded-full">
								Edit name & photo
							</Button>
						</div>
						<ContactList
							label="My devices"
							rows={[
								{
									contact: me,
									status: 'This device',
									tone: 'success',
									trailing: <span />,
								},
								{ contact: myPhone, status: 'Online · accepts automatically' },
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'scan',
				label: 'Show QR',
				screen: (
					<SheetPreview title="Add my device" behind={contactsBehind}>
						<ShareLink
							url="https://usewaft.app/mine/9F3K-T7QA"
							note="On your other device: Add device → Scan."
						/>
					</SheetPreview>
				),
			},
			{
				id: 'done',
				label: 'Added',
				screen: (
					<SheetPreview title="Pixel 8 is yours now" behind={contactsBehind}>
						<div className="flex justify-center py-2">
							<ContactFace contact={myPhone} size={80} />
						</div>
						<SettingsList
							rows={[
								{
									kind: 'toggle',
									label: 'Accept without asking',
									description: 'Your own devices',
									on: true,
								},
							]}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{P('Done')}
						</div>
					</SheetPreview>
				),
			},
		],
	},
	{
		id: 'receive',
		title: 'Receive',
		quote: 'Sara sent me something',
		decisions: [
			['Who (face), what, how big.', 'Accept', 'Decline.'],
			[
				'Progress on their face.',
				'— (Cancel secondary)',
				'Stall → saved, continues.',
			],
			['Where it is now.', 'Open', 'Name conflict → keep both / replace.'],
		],
		counts: {
			today: '“Download in progress” without real progress.',
			proposed: 'Accept → Open = 2 taps; 0 from own devices.',
		},
		gaps: [
			'iOS: only while open — do people notice the notice?',
			'Notification layout is OS-drawn.',
		],
		states: [
			{
				id: 'home',
				label: 'Save folder and requests',
				screen: homeScreen(<ReceivePage />),
			},
			{
				id: 'receiving',
				label: 'Receiving a link',
				screen: runningScreen(linkReceive(), <ReceivePage />),
			},
			{
				id: 'connecting',
				label: 'Connecting to a link',
				screen: runningScreen(
					linkReceive({ items: [], done: 0, total: 0 }),
					<ReceivePage />
				),
			},
			{
				id: 'saved-to-folder',
				label: 'Browser: saved to a folder',
				screen: receivedScreen('Photos'),
			},
			{
				id: 'download-requested',
				label: 'Browser: download requested, copy gone',
				screen: receivedScreen(null),
			},
			{
				id: 'request',
				label: 'Incoming request',
				screen: (
					<SheetPreview title="Sara wants to send you" behind={sendIdle}>
						<div className="flex items-center gap-3">
							<ContactFace contact={sara} size={56} showLabel={false} />
							<div className="text-sm">
								<div className="font-medium">1 folder, 3 files</div>
								<div className="text-muted-foreground">
									1.6 GB · saves to Downloads/Waft
								</div>
							</div>
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'request-sender-folder',
				label: 'Request: sender has a folder',
				screen: (
					<SheetPreview title="Sara wants to send you files" behind={sendIdle}>
						<IncomingRequestDetails
							request={{
								sender: sara,
								title: 'beach.jpg + 11',
								totalSize: 48_000_000,
								savesTo: 'Photos from Sara',
							}}
							onChooseFolder={() => {}}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'request-picked-folder',
				label: 'Request: saving elsewhere',
				screen: (
					<SheetPreview title="Sara wants to send you files" behind={sendIdle}>
						<IncomingRequestDetails
							request={{
								sender: sara,
								title: 'beach.jpg + 11',
								totalSize: 48_000_000,
								savesTo: 'Holiday 2026',
							}}
							onChooseFolder={() => {}}
							alwaysSaveHere={{ checked: true, onChange: () => {} }}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'declined',
				label: 'Declined · Undo (5 s before Sara is told)',
				screen: (
					<SheetPreview title="Declined" behind={sendIdle}>
						<DeclinedOffer
							request={{
								sender: sara,
								title: '1 folder, 3 files',
								totalSize: 1_600_000_000,
								savesTo: 'Downloads/Waft',
								declined: true,
							}}
							onUndo={() => {}}
						/>
					</SheetPreview>
				),
			},
			{
				id: 'left',
				label: 'Left for the device it’s for · Undo',
				screen: (
					<SheetPreview title="Left for Ayoub’s iPad" behind={sendIdle}>
						<DeclinedOffer
							request={{
								sender: sara,
								title: '1 folder, 3 files',
								totalSize: 1_600_000_000,
								savesTo: 'Downloads/Waft',
								insteadOf: 'Ayoub’s iPad',
								declined: true,
							}}
							onUndo={() => {}}
						/>
					</SheetPreview>
				),
			},
			{
				id: 'progress',
				label: 'Receiving',
				screen: (
					<ScreenShell
						title="Receiving"
						back
						nav="receive"
						action={S('Cancel', 'ghost')}
					>
						<RecipientProgress
							recipients={[
								{
									contact: sara,
									value: 64,
									status: '31 MB/s · about 20 s left',
									hint: 'kids-beach.mov',
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'saving',
				label: 'All here, being saved (#587)',
				screen: (
					<ScreenShell
						title="Receiving"
						back
						nav="receive"
						action={S('Cancel', 'ghost')}
					>
						<RecipientProgress
							recipients={[
								{
									contact: sara,
									value: 100,
									status: 'Saving…',
									hint: 'kids-beach.mov',
									stage: 'finishing',
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'done',
				label: 'Received',
				screen: (
					<ScreenShell
						title="Received"
						back
						nav="receive"
						action={
							<>
								{S('Show in folder')}
								{P('Open')}
							</>
						}
					>
						<div className="flex justify-center py-4">
							<ContactFace
								contact={sara}
								size={80}
								progress={100}
								tone="success"
							/>
						</div>
						<p className="text-center text-sm">
							1 folder, 3 files from Sara · Downloads/Waft
						</p>
					</ScreenShell>
				),
			},
			{
				id: 'landed',
				label: 'Auto-accepted (own device)',
				screen: (
					<ScreenShell title="Send">
						<StatusNotice
							tone="success"
							title="3 photos from your Pixel 8"
							action={
								<Button size="xs" variant="ghost">
									Open
								</Button>
							}
						>
							Saved just now.
						</StatusNotice>
						<FaceRow label="Send to" contacts={everyone} add="Add" />
					</ScreenShell>
				),
			},
			{
				id: 'conflict',
				label: 'Name conflict',
				screen: (
					<SheetPreview title="tickets.pdf already exists" behind={sendIdle}>
						<p className="text-sm">
							Keep both saves the new one as “tickets (1).pdf”.
						</p>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Replace')}
							{P('Keep both')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'ios',
				label: 'Receive tab (iOS note)',
				screen: (
					<ScreenShell title="Receive" nav="receive" action={P('Receive')}>
						<StatusNotice tone="info" title="Keep Waft open to receive">
							iPhone pauses apps in the background. Your contacts can still send
							when you open it.
						</StatusNotice>
						<Input
							className="rounded-full"
							placeholder="Paste a Waft link"
							aria-label="Waft link"
						/>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'browser-link',
		title: 'Open a link in a browser (issue 481)',
		quote: 'Someone sent me a link and I don’t have Waft',
		decisions: [
			[
				'Someone sent files; the browser is slower than the app.',
				'Receive',
				'Open in the Waft app, or get it.',
			],
			['How far along it is, and to keep this tab open.', 'Wait', 'Cancel.'],
			[
				'Why it failed, in plain words.',
				'Try again (same link)',
				'Done, or report it.',
			],
		],
		counts: {
			today: 'Raw link in a text box; a relay note hidden after one tap.',
			proposed: 'Receive = 1 tap; the app offer stays on every state.',
		},
		gaps: ['Do people install the app from here, or finish in the browser?'],
		states: [
			{
				id: 'landing',
				label: 'Share link opened',
				screen: (
					<ScreenShell title="Receive" nav="receive" action={P('Receive')}>
						<section className="flex flex-col items-center gap-3 py-4 text-center">
							<ContactFace
								contact={{ name: 'Sender' }}
								size={80}
								showLabel={false}
							/>
							<h2 className="font-semibold text-lg">Someone sent you files</h2>
							<p className="max-w-sm text-muted-foreground text-sm">
								Receive them while the sender keeps Waft open. The link stops
								working once they close it.
							</p>
						</section>
						<Button
							variant="ghost"
							size="sm"
							className="self-center rounded-full text-muted-foreground"
						>
							Use a different link
						</Button>
						<BrowserLinkNotes
							direction="download"
							link="https://usewaft.app/receive#k7f2"
							os="android"
						/>
					</ScreenShell>
				),
			},
			{
				id: 'receiving',
				label: 'Downloading',
				screen: (
					<ScreenShell
						title="Receiving"
						nav="receive"
						action={S('Cancel', 'ghost')}
					>
						<RecipientProgress
							recipients={[
								{
									contact: { name: 'Sender' },
									value: 42,
									status: 'kids-beach.mov · Via relay · 3 MB/s',
								},
							]}
						/>
						<BrowserLinkNotes direction="download" active os="android" />
					</ScreenShell>
				),
			},
			{
				id: 'failed',
				label: 'Failed → Try again',
				screen: (
					<ScreenShell
						title="Couldn't receive"
						nav="receive"
						action={
							<>
								{S('Done')}
								{P('Try again')}
							</>
						}
					>
						<div className="flex justify-center py-4">
							<ContactFace
								contact={{ name: 'Sender' }}
								size={80}
								tone="error"
								showLabel={false}
							/>
						</div>
						<p className="text-center text-sm">kids-beach.mov · 48 MB</p>
						<StatusNotice
							tone="error"
							title="The sender stopped sharing before it finished."
						/>
						<BrowserLinkNotes direction="download" os="windows" />
					</ScreenShell>
				),
			},
			{
				id: 'request',
				label: 'Request link opened',
				screen: (
					<ScreenShell title="Send" action={P('Send to Sara')}>
						<BrowserLinkNotes
							direction="upload"
							link="https://usewaft.app/request#x"
							os="macos"
						/>
						<p className="text-muted-foreground text-sm">
							Sara asked you for files. Pick what to send and it goes straight
							to them. No account needed.
						</p>
					</ScreenShell>
				),
			},
			{
				id: 'boot-loading',
				label: 'Starting',
				screen: <CoreLoading delayMs={0} />,
			},
			{
				id: 'boot-failed',
				label: "Couldn't start",
				screen: (
					<CoreFailed
						error="Waft couldn't download its browser engine."
						reload={() => {}}
					/>
				),
			},
		],
	},
	{
		id: 'contacts',
		title: 'Contacts',
		quote: 'Who can I send to?',
		decisions: [
			[
				'My devices first, then people; who is online.',
				'Tap a contact',
				'Add from the + button.',
			],
			[
				'Their name/photo, my nickname, auto-accept.',
				'Change and leave',
				'Remove (silent).',
			],
		],
		counts: { today: 'Settings → Devices.', proposed: 'Contacts tab = 1 tap.' },
		gaps: ['Is silent removal fair to the other person?'],
		states: [
			{
				id: 'own-devices',
				label: 'Only my devices are paired',
				screen: (
					<CoreProvider client={withActivity(faceClient(false))}>
						<ContactsPage onOpenMe={() => {}} onOpenMap={() => {}} />
					</CoreProvider>
				),
			},
			{
				id: 'home',
				label: 'People and My devices',
				screen: homeScreen(
					<ContactsPage onSend={() => {}} onOpenMap={() => {}} />
				),
			},
			{
				id: 'list',
				label: 'List',
				screen: (
					<ScreenShell title="Contacts" nav="contacts">
						<button
							type="button"
							className="-mx-2 flex items-center gap-3 rounded-2xl p-2 text-left hover:bg-muted/60"
						>
							<ContactFace contact={me} size={52} showLabel={false} />
							<span className="flex-1">
								<span className="block font-semibold">Ayoub</span>
								<span className="block text-muted-foreground text-xs">
									My profile · 2 devices
								</span>
							</span>
						</button>
						<ContactList
							label="My devices"
							rows={[
								{ contact: myPhone, status: 'Online · accepts automatically' },
							]}
						/>
						<ContactList
							label="People"
							action={
								<Button size="xs" variant="ghost" className="rounded-full">
									+ Add
								</Button>
							}
							rows={[
								{ contact: sara, status: 'Online', tone: 'success' },
								{ contact: saraLaptop, status: 'Seen 2 h ago' },
								{
									contact: omar,
									status: 'Online',
									tone: 'success',
									badge: 'Added by link',
								},
								{ contact: mum, status: 'Seen yesterday' },
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'list-bluetooth',
				label: 'List: nearby over Bluetooth',
				screen: (
					<ScreenShell title="Contacts" nav="contacts">
						<ContactList
							label="People"
							rows={[
								{ contact: omar, status: 'Nearby over Bluetooth' },
								{ contact: mum, status: 'Seen yesterday' },
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'detail',
				label: 'Contact',
				screen: (
					<ScreenShell
						title="Sara · iPhone"
						back
						nav="contacts"
						action={P('Send to Sara')}
					>
						<div className="flex flex-col items-center gap-1 py-2">
							<ContactFace contact={sara} size={88} showLabel={false} />
							<div className="font-semibold text-lg">Sara</div>
							<div className="text-muted-foreground text-xs">
								Verified in person · Nov 28
							</div>
						</div>
						<SettingsList
							rows={[
								{ kind: 'value', label: 'Name on this device', value: 'Wife' },
								{ kind: 'value', label: 'Photo', value: 'Theirs' },
								{ kind: 'toggle', label: 'Accept without asking', on: true },
								{
									kind: 'choice',
									label: 'Save files from Sara to',
									value: 'default',
									options: [
										{ value: 'default', label: 'Your save folder' },
										{ value: 'choose', label: 'Other folder…' },
									],
									onChange: () => {},
								},
							]}
						/>
						<Button
							variant="ghost"
							className="self-center rounded-full text-destructive-foreground"
						>
							Remove contact
						</Button>
					</ScreenShell>
				),
			},
			{
				id: 'detail-save-folder',
				label: 'Contact: own save folder',
				screen: (
					<ScreenShell
						title="Sara · iPhone"
						back
						nav="contacts"
						action={P('Send to Sara')}
					>
						<div className="flex flex-col items-center gap-1 py-2">
							<ContactFace contact={sara} size={88} showLabel={false} />
							<div className="font-semibold text-lg">Sara</div>
						</div>
						<SettingsList
							rows={[
								{ kind: 'value', label: 'Name on this device', value: 'Wife' },
								{ kind: 'toggle', label: 'Accept without asking', on: true },
								{
									kind: 'choice',
									label: 'Save files from Sara to',
									value: 'path',
									options: [
										{ value: 'default', label: 'Your save folder' },
										{ value: 'path', label: 'Photos from Sara' },
										{ value: 'choose', label: 'Other folder…' },
									],
									onChange: () => {},
								},
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'detail-older',
				label: 'My device: older version',
				screen: (
					<ScreenShell
						title="iPad"
						back
						nav="contacts"
						action={P('Send to iPad')}
					>
						<div className="flex flex-col items-center gap-1 py-2">
							<ContactFace
								contact={toFace(olderIpad)}
								size={88}
								showLabel={false}
							/>
							<div className="font-semibold text-lg">iPad</div>
							<div className="text-muted-foreground text-xs">
								Seen 2 days ago
							</div>
						</div>
						<StatusNotice tone="info" title={olderVersion(olderIpad) ?? ''}>
							Update it for full holding and delivery receipts.
						</StatusNotice>
						<SettingsList
							rows={[
								{ kind: 'value', label: 'Name on this device', value: 'iPad' },
								{ kind: 'toggle', label: 'Favourite', on: false },
								{ kind: 'toggle', label: 'This is my device', on: true },
							]}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'empty',
				label: 'Empty',
				screen: (
					<ScreenShell
						title="Contacts"
						nav="contacts"
						action={
							<>
								{S('Add my device')}
								{P('Add a contact')}
							</>
						}
					>
						<section className="flex flex-col items-center gap-2 py-10 text-center">
							<ContactFace contact={me} size={72} showLabel={false} />
							<h2 className="font-semibold text-lg">Just you so far</h2>
							<p className="max-w-xs text-muted-foreground text-sm">
								Add your other devices and the people you send to.
							</p>
						</section>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'outbox',
		title: 'Outbox',
		quote: 'Send it when she’s back',
		decisions: [
			[
				'What is waiting, for whom, since when.',
				'— (sends by itself)',
				'Cancel one.',
			],
			['After 7 days: still send?', 'Keep waiting', 'Cancel.'],
			[
				'A file moved before delivery.',
				'Send the rest',
				'Find the file / cancel.',
			],
		],
		counts: {
			today: 'Unfinished sends with Resume (this branch’s predecessor).',
			proposed: '0 taps; it goes when you’re both online.',
		},
		gaps: ['Persistent outbox and moved-file detection (engine).'],
		states: [
			{
				// The real section over a sample core: what History shows (#447).
				id: 'in-history',
				label: 'In History',
				screen: (
					<CoreProvider client={withActivity(waitingClient)}>
						<NavCounts.Provider value={{ history: waitingSample.length - 1 }}>
							<ScreenShell title="History" nav="history">
								<WaitingToSend />
								<HistoryList
									groups={[
										{
											day: 'Today',
											entries: [
												{
													direction: 'in',
													title: '3 photos',
													who: myPhone,
													when: '09:12',
													status: 'Saved',
													tone: 'success',
												},
											],
										},
									]}
								/>
							</ScreenShell>
						</NavCounts.Provider>
					</CoreProvider>
				),
			},
			{
				// Each state's route, as the sheet of a waiting send draws it (#835).
				id: 'routes',
				label: 'In its sheet: where each send is',
				screen: (
					<SheetPreview title="Where each send is" behind={sendIdle}>
						<div className="flex flex-col gap-6">
							{waitingSample.slice(0, 5).map((send) => (
								<SendRoute
									key={send.id}
									label={send.id}
									stops={outboxRoute(send, waitingContacts, t)}
								/>
							))}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'stale',
				label: '7 days later',
				screen: (
					<SheetPreview title="Still send to Mum?" behind={sendIdle}>
						<p className="text-sm">Mum’s iPad hasn’t been online for 7 days.</p>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Cancel send')}
							{P('Keep waiting')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'moved',
				label: 'File moved',
				screen: (
					<SheetPreview title="A file moved" behind={sendIdle}>
						<StatusNotice
							tone="warning"
							title="kids-beach.mov is no longer where it was"
						>
							The other 3 items can still go to Mum.
						</StatusNotice>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Cancel')}
							{P('Send the rest')}
						</div>
					</SheetPreview>
				),
			},
		],
	},
	{
		id: 'first-run',
		title: 'First run',
		quote: 'Get this working',
		decisions: [
			[
				'Your name and an optional photo; only contacts see them.',
				'Continue',
				'Edit later in Me.',
			],
			['Ready: add a device or a person.', 'Add my device', 'Skip to Send.'],
		],
		counts: { today: 'No first run.', proposed: '1–2 taps to Ready.' },
		gaps: ['Do people add a photo?'],
		states: [
			{
				id: 'profile',
				label: 'Your profile',
				screen: (
					<ScreenShell title="Hi! Who’s sending?" back action={P('Continue')}>
						<div className="flex flex-col items-center gap-3 py-4">
							<ContactFace contact={me} size={96} showLabel={false} />
							<Button size="sm" variant="secondary" className="rounded-full">
								Add a photo
							</Button>
						</div>
						<Input
							className="rounded-full text-center"
							defaultValue="Ayoub"
							aria-label="Your name"
						/>
						<p className="text-center text-muted-foreground text-xs">
							Only your contacts see your name and photo.
						</p>
					</ScreenShell>
				),
			},
			{
				id: 'ready',
				label: 'Ready',
				screen: (
					<ScreenShell
						title="You’re set"
						back
						action={
							<>
								{S('Skip')}
								{P('Add my device')}
							</>
						}
					>
						<section className="flex flex-col items-center gap-2 py-10 text-center">
							<ContactFace contact={me} size={88} showLabel={false} />
							<h2 className="font-semibold text-lg">Add your phone next</h2>
							<p className="max-w-xs text-muted-foreground text-sm">
								Then sending to it is one tap, from anywhere.
							</p>
						</section>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'history',
		title: 'History',
		quote: 'Where did that file go?',
		decisions: [
			['Who (face), what, when.', 'Tap → Open', 'Missing file → show folder.'],
		],
		counts: { today: 'Rows led by tickets/IDs.', proposed: '1 tap to open.' },
		gaps: ['Search by person or file name?'],
		states: [
			{
				id: 'in-progress',
				label: 'In progress',
				screen: runningScreen(
					linkReceive({ route: 'direct' }),
					<HistoryPage />
				),
			},
			{
				id: 'places',
				label: 'In progress, needs attention, completed (#592)',
				screen: (
					<CoreProvider client={withActivity(activityClient())}>
						<TransfersProvider>
							<SenderProvider>
								<NavCounts.Provider value={{ history: 3, attention: 4 }}>
									<HistoryPage />
								</NavCounts.Provider>
							</SenderProvider>
						</TransfersProvider>
					</CoreProvider>
				),
			},
			{
				id: 'receiving-sheet',
				label: 'A receive, open (#771)',
				screen: (
					<SheetPreview title="Receiving from Sara">
						<div data-steady="receive: running" className="flex flex-col gap-4">
							<TransferProgress
								who={sara}
								item="Beach day.mp4"
								value={30}
								line="30% · 1.2 MB/s · about 25 s left"
							/>
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Stop')}
							{S('Hide')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'received-sheet',
				label: 'The same receive, done (#771)',
				screen: (
					<SheetPreview title="Received from Sara">
						<div data-steady="receive: done" className="flex flex-col gap-4">
							<TransferProgress
								who={sara}
								item="Beach day.mp4"
								value={100}
								done
								line="Done · On local network · 42 MB · Dec 23, 2026, 10:52 PM"
							/>
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Show in folder')}
							{P('Open')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'put-off',
				label: 'An offer put off (#771)',
				screen: (
					<CoreProvider client={withActivity(putOffClient())}>
						<TransfersProvider>
							<SenderProvider>
								<HistoryPage />
							</SenderProvider>
						</TransfersProvider>
					</CoreProvider>
				),
			},
			{
				id: 'outcomes',
				label: 'How each send ended (#584)',
				screen: (
					<CoreProvider client={withActivity(outcomesClient())}>
						<TransfersProvider>
							<SenderProvider>
								<HistoryPage />
							</SenderProvider>
						</TransfersProvider>
					</CoreProvider>
				),
			},
			{
				id: 'list',
				label: 'List',
				screen: (
					<ScreenShell title="History" nav="history">
						<HistoryList
							groups={[
								{
									day: 'Today',
									entries: [
										{
											direction: 'in',
											title: '3 photos',
											who: myPhone,
											when: '09:12',
											status: 'Saved',
											tone: 'success',
										},
										{
											id: 'holiday-sara',
											direction: 'out',
											title: 'Holiday 2026 + 3',
											who: sara,
											when: '08:40',
											status: 'Delivered',
											tone: 'success',
										},
										{
											id: 'holiday-mum',
											direction: 'out',
											title: 'Holiday 2026 + 3',
											who: mum,
											when: '08:40',
											status: 'In outbox',
											tone: 'warning',
										},
										{
											id: 'invoice-omar',
											direction: 'out',
											title: 'invoice.pdf',
											who: omar,
											when: '08:15',
											status: 'Declined',
											tone: 'muted',
											actions: [
												{
													label: 'Send again',
													ariaLabel: 'Send again to Omar',
													onClick: () => {},
												},
											],
										},
										{
											id: 'scans-sara',
											direction: 'out',
											title: 'Scans + 2',
											who: sara,
											when: '07:50',
											status: 'These files are gone.',
											tone: 'error',
											actions: [
												{
													label: 'Pick again',
													ariaLabel: 'Pick the files again for Sara',
													onClick: () => {},
												},
											],
										},
									],
								},
								{
									day: 'Yesterday',
									entries: [
										{
											direction: 'in',
											title: 'tickets.pdf',
											who: omar,
											when: '11:20',
											status: 'Failed',
											tone: 'error',
										},
									],
								},
							]}
						/>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'settings',
		title: 'Settings',
		quote: 'Change where files go',
		decisions: [
			[
				'Current value of each setting.',
				'Tap to change',
				'Applies immediately.',
			],
		],
		counts: {
			today: '4 settings pages.',
			proposed: 'One page, frequent first.',
		},
		gaps: ['Which settings are visited?'],
		states: [
			{
				id: 'main',
				label: 'Main',
				screen: (
					<CoreProvider client={withActivity(settingsClient)}>
						<SettingsPage />
					</CoreProvider>
				),
			},
			{
				id: 'appearance',
				label: 'Colour theme',
				screen: (
					<div data-palette="teal" className="h-full">
						<ScreenShell title="Appearance" nav="settings">
							<div className="mx-auto w-full max-w-sm rounded-3xl bg-muted/60 pt-3 wrap-anywhere">
								<Appearance
									settings={{
										theme: 'system',
										accent: 'teal',
										deviceColors: false,
									}}
									deviceHue={null}
									patch={() => {}}
								/>
							</div>
						</ScreenShell>
					</div>
				),
			},
			...(
				[
					[],
					[
						'https://relay.example.org/',
						'https://a-much-longer-name-for-a-relay.home.example.org:7443/',
					],
				] as const
			).map((relays) => ({
				id: relays.length ? 'relays' : 'relays-none',
				label: relays.length ? 'Advanced: own relays' : 'Advanced: no relays',
				screen: (
					<ScreenShell title="Settings" nav="settings">
						<div className="rounded-3xl bg-muted/60 pt-3">
							<RelayList
								relays={[...relays]}
								onChange={async () => {
									throw new Error(
										"That isn't a relay's address. Use https:// and a name, like https://relay.example.org"
									)
								}}
							/>
						</div>
					</ScreenShell>
				),
			})),
			...([false, true] as const).map((hideNames) => ({
				id: hideNames ? 'private' : 'notification',
				label: hideNames ? 'Hide names on' : 'Hide names off',
				screen: (
					<ScreenShell title="Notifications" nav="settings">
						<div className="rounded-3xl bg-muted/60 py-3">
							<NotificationPreview level="all" hideNames={hideNames} />
						</div>
					</ScreenShell>
				),
			})),
			...(['', 'http://192.168.1.5:8000/latest.json'] as const).map((feed) => ({
				id: feed ? 'developer-feed' : 'developer',
				label: feed ? 'Waft Dev: feed saved' : 'Waft Dev: no test feed',
				screen: (
					<CoreProvider
						client={withActivity({
							...settingsClient,
							testFeed: async () => feed || null,
						} as WaftClient)}
					>
						<ScreenShell title="Developer" nav="settings">
							<Developer />
						</ScreenShell>
					</CoreProvider>
				),
			})),
			...shareLogStates,
			{
				id: 'usage-ask',
				label: 'Share whether sends work (next launch, on Send)',
				screen: (
					<SheetPreview
						title="Share whether your sends work?"
						behind={sendIdle}
					>
						<p className="text-muted-foreground text-sm">
							Once a day, Waft tells us how many sends finished and how many
							failed. No names, no files, nothing that points to you.
						</p>
						<p className="text-muted-foreground text-sm">
							Today so far: 3 finished, 1 failed
						</p>
						<Button variant="link" className="h-auto self-start p-0">
							See exactly what’s sent
						</Button>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('No thanks')}
							{P('Share')}
						</div>
					</SheetPreview>
				),
			},
		],
	},
	{
		id: 'drop-folder',
		title: 'Drop folder',
		quote: 'Whatever I save into Scans should just end up on Sara’s laptop.',
		decisions: [
			[
				'Which folder, and who its files go to.',
				'Send files saved in a folder…',
				'Remove stops it; what was sent stays sent.',
			],
			[
				'The receiver says yes once; later files from that folder arrive unasked.',
				'Accept, or Save somewhere else…',
				'Stop on the sender’s page makes the next one ask again.',
			],
		],
		counts: { today: 'Pick and send each file.', proposed: 'Set up once.' },
		gaps: ['Desktop only; phones and the browser don’t show it.'],
		states: [
			{
				id: 'none',
				label: 'None yet',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'watching',
				label: 'Up to date',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[
								{
									id: 'scans',
									path: '~/Documents/Scans',
									status: { kind: 'upToDate' },
								},
							]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'sending',
				label: 'Sending, with Unsend',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[
								{
									id: 'scans',
									path: '~/Documents/Scans',
									status: { kind: 'sending', count: 3 },
								},
							]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'paused',
				label: 'Paused',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[
								{
									id: 'scans',
									path: '~/Documents/Scans',
									status: { kind: 'paused' },
								},
							]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'holding',
				label: 'Waiting for the receiver',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[
								{
									id: 'scans',
									path: '~/Documents/Scans',
									status: { kind: 'holding', count: 3 },
								},
							]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'declined',
				label: 'Receiver declined',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<DropFolderSection
							name="Sara"
							folders={[
								{
									id: 'scans',
									path: '~/Documents/Scans',
									status: { kind: 'declined' },
								},
							]}
							onAdd={() => {}}
							onRemove={() => {}}
							onResume={() => {}}
							onPause={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'asked',
				label: 'Receiver: asked once',
				screen: (
					<SheetPreview title="Sara wants to keep sending you files from Scans">
						<IncomingRequestDetails
							request={{
								sender: sara,
								title: 'receipt.pdf',
								totalSize: 182_000,
								savesTo: 'Downloads',
								dropFolder: 'Scans',
							}}
							onChooseFolder={() => {}}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
			{
				id: 'accepted',
				label: 'Receiver: accepted folders',
				screen: (
					<ScreenShell title="Sara" nav="contacts">
						<AcceptedDropFolders
							name="Sara"
							folders={[
								{ id: 'scans', name: 'Scans', savesTo: 'Tax 2026' },
								{ id: 'photos', name: 'Camera', savesTo: 'Downloads' },
							]}
							onStop={() => {}}
						/>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'devices',
		title: 'Devices map',
		quote: 'Can I send to them now, and where is the send that is waiting?',
		decisions: [
			[
				'This device in the middle; direct on the inner ring, relay further out, offline on the outer one.',
				'Tap a device',
				'Swipe the sheet down.',
			],
			[
				'A held send as an arrow from the desktop keeping it to who it waits for.',
				'Show route',
				'Close the route, or cancel the send.',
			],
		],
		counts: {
			today: 'Map of cards; a held send is a dot.',
			proposed: 'Waiting send → its route: 1 tap.',
		},
		gaps: ['Holder settings need the core; see the app.'],
		states: [
			{
				id: 'map',
				label: 'At rest',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={sampleDevices}
							onOpen={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'held',
				label: 'A send on its way',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={heldDevices}
							sends={[heldSend]}
							waiting={new Set(['Mum'])}
							keeping={new Set(['Office PC'])}
							meHolds="2.1 of 10 GB"
							onOpen={() => {}}
						/>
					</ScreenShell>
				),
			},
			{
				id: 'route',
				label: 'Its route',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={heldDevices}
							sends={[heldSend]}
							waiting={new Set(['Mum'])}
							keeping={new Set(['Office PC'])}
							onOpen={() => {}}
							onCancel={() => {}}
							initialRoute="held-1"
						/>
					</ScreenShell>
				),
			},
			{
				id: 'device',
				label: 'A device tapped',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={heldDevices}
							sends={[heldSend]}
							onOpen={() => {}}
							onSend={() => {}}
							initialSelected="Office PC"
						/>
					</ScreenShell>
				),
			},
			{
				id: 'older',
				label: 'An older device tapped',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={sampleDevices.map((c) =>
								c.id === 'iPad' ? { ...olderIpad, appVersion: null } : c
							)}
							onOpen={() => {}}
							onSend={() => {}}
							initialSelected="iPad"
						/>
					</ScreenShell>
				),
			},
			{
				id: 'crowded',
				label: 'Many contacts',
				screen: (
					<ScreenShell title="Devices" nav="contacts">
						<DevicesMap
							me={{ id: 'me', name: 'MacBook', kind: 'computer' }}
							contacts={[
								...sampleDevices,
								...['Lina', 'Yusuf', 'Hana', 'Zaid', 'Noor'].map((n, i) =>
									device(n, { online: i % 2 === 0 })
								),
							]}
							onOpen={() => {}}
						/>
					</ScreenShell>
				),
			},
		],
	},
	{
		id: 'face',
		title: 'Choose a picture',
		quote: 'I want to recognise my phone quickly.',
		decisions: [
			[
				'Choose an animal or a photo.',
				'Choose an animal',
				'Use the selected picture.',
			],
		],
		counts: {
			today: 'Open the studio, customise a character and save.',
			proposed: 'Choose an animal, select one, confirm.',
		},
		gaps: [],
		states: [
			{
				id: 'animals',
				label: 'Animal picker',
				screen: <AnimalPreview />,
			},
			{
				id: 'sizes',
				label: '32 and 64 px, offline and selected',
				screen: <AnimalSizes />,
			},
			{
				id: 'mine',
				label: 'Me, with other devices',
				screen: (
					<CoreProvider client={withActivity(faceClient(false))}>
						<MePage />
					</CoreProvider>
				),
			},
			{
				id: 'other-device',
				label: 'Another device’s face',
				screen: (
					<CoreProvider client={withActivity(faceClient(false))}>
						<ContactDetailPage device={facePhone} onBack={() => {}} />
					</CoreProvider>
				),
			},
			{
				id: 'other-device-off',
				label: 'New face waits for a device that is off',
				screen: (
					<CoreProvider client={withActivity(faceClient(false))}>
						<ContactDetailPage device={faceDevices[1]} onBack={() => {}} />
					</CoreProvider>
				),
			},
			{
				id: 'shared',
				label: 'One face on all devices',
				screen: (
					<CoreProvider client={withActivity(faceClient(true))}>
						<ContactDetailPage device={facePhone} onBack={() => {}} />
					</CoreProvider>
				),
			},
		],
	},
	whatsNewFlow,
	{
		id: 'holding-for-others',
		title: 'Holding for others',
		quote: 'What is my computer keeping for other people?',
		decisions: [
			['What this desktop keeps, for whom, until when.', '—', 'Drop one.'],
			['Change how much it keeps, or stop.', '—', 'Manage in Settings.'],
		],
		counts: {
			today: 'People → Map → scroll to the bottom.',
			proposed:
				'On People; in History, with a count on its tab; Settings → Hold sends.',
		},
		gaps: [],
		states: [
			{
				// The real sections over a sample core, as a desktop shows them (#448).
				id: 'in-history',
				label: 'In History (desktop)',
				screen: (
					<CoreProvider client={withActivity(holdingClient)}>
						<NavCounts.Provider value={{ history: 2 + 3 }}>
							<ScreenShell title="History" nav="history">
								<WaitingToSend />
								<HoldingForOthers />
								<HistoryList
									groups={[
										{
											day: 'Today',
											entries: [
												{
													direction: 'in',
													title: '3 photos',
													who: myPhone,
													when: '09:12',
													status: 'Saved',
													tone: 'success',
												},
											],
										},
									]}
								/>
							</ScreenShell>
						</NavCounts.Provider>
					</CoreProvider>
				),
			},
			{
				id: 'settings-row',
				label: 'Settings row (desktop)',
				screen: (
					<ScreenShell title="Settings" nav="settings">
						<section className="flex flex-col gap-2">
							<h2 className="font-medium text-muted-foreground text-xs uppercase tracking-wide">
								Receiving
							</h2>
							<SettingsList
								rows={[
									{ kind: 'value', label: 'Save files to', value: 'Downloads' },
									{
										kind: 'value',
										label: 'Hold sends',
										value: 'On · 1.4 GB / 10 GB · 3 sends',
										onClick: () => {},
									},
									{
										kind: 'toggle',
										label: 'Accept from my devices without asking',
										on: true,
									},
								]}
							/>
						</section>
					</ScreenShell>
				),
			},
			{
				id: 'empty-holder',
				label: 'Nothing held',
				screen: (
					<CoreProvider client={withActivity(idleHoldingClient)}>
						<HoldingPage />
					</CoreProvider>
				),
			},
			{
				id: 'settings-screen',
				label: 'Settings → Hold sends',
				screen: (
					<CoreProvider client={withActivity(holdingClient)}>
						<HoldingPage />
					</CoreProvider>
				),
			},
			{
				id: 'devices-card',
				label: 'Devices map card',
				screen: (
					<CoreProvider client={withActivity(holdingClient)}>
						<DevicesPage />
					</CoreProvider>
				),
			},
			{
				id: 'people-offer',
				label: 'People, asked once (desktop)',
				screen: (
					<CoreProvider client={withActivity(idleHoldingClient)}>
						<ScreenShell title="People" nav="contacts">
							<HoldSends offer />
						</ScreenShell>
					</CoreProvider>
				),
			},
			{
				id: 'people-row',
				label: 'People, afterwards (desktop)',
				screen: (
					<CoreProvider client={withActivity(holdingClient)}>
						<ScreenShell title="People" nav="contacts">
							<HoldSends />
						</ScreenShell>
					</CoreProvider>
				),
			},
		],
	},
	{
		id: 'app-access',
		title: 'App access',
		quote: 'Can my script put files here by itself?',
		decisions: [
			['Which app, what it may do, for how long.', '—', 'Make its link.'],
			['Is this still needed?', '—', 'Remove.'],
		],
		counts: {
			today: 'Not possible: only Waft, LocalSend and Wormhole.',
			proposed: 'Settings → App access → Allow an app.',
		},
		gaps: [],
		states: [
			{
				id: 'list',
				label: 'What was allowed',
				screen: (
					<CoreProvider client={withActivity(appsClient)}>
						<ScreenShell title="App access" back nav="settings">
							<AppAccessSettings />
						</ScreenShell>
					</CoreProvider>
				),
			},
			{
				id: 'send-out',
				label: 'Other apps send with Waft (Mac)',
				screen: (
					<ScreenShell title="App access" back nav="settings">
						<AppsMaySend on onChange={() => {}} />
					</ScreenShell>
				),
			},
			{
				id: 'allow',
				label: 'Allow an app',
				screen: (
					<CoreProvider client={withActivity(appsClient)}>
						<SheetPreview title="Allow an app" behind={sendIdle}>
							<AllowAppForm id="allow" onAllow={() => {}} />
							{P('Make its link')}
						</SheetPreview>
					</CoreProvider>
				),
			},
			{
				id: 'link',
				label: 'Its link, shown once',
				screen: (
					<SheetPreview title="Give this link to the app" behind={sendIdle}>
						<AppLink
							name="Backup script"
							link="peerdrop://v2/ae58ff8833241ac8?m=push#t=sample"
							legacyLink="peerdrop://v1/ae58ff8833241ac8?m=push#t=sample"
						/>
						{P('Done')}
					</SheetPreview>
				),
			},
			{
				id: 'request',
				label: 'An allowed app asks',
				screen: (
					<SheetPreview
						title="Research agent wants to send you files"
						behind={sendIdle}
					>
						<IncomingRequestDetails
							request={{
								sender: { name: 'Research agent' },
								title: 'report.pdf + 2',
								totalSize: 3_400_000,
								savesTo: 'Downloads',
							}}
						/>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							{S('Decline')}
							{P('Accept')}
						</div>
					</SheetPreview>
				),
			},
		],
	},
]
