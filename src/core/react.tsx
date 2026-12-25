import { isTauri } from '@tauri-apps/api/core'
import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useEffect,
	useState,
	useSyncExternalStore,
} from 'react'
import { IS_TAURI } from '@/lib/platform'
import { errorMessage, type WaftClient } from './client'
import { createTauriClient } from './tauri-adapter'
import type {
	CoreEvent,
	HistoryEntry,
	Holding,
	Settings,
	UpdateInfo,
} from './types'
import { createWasmClient } from './wasm-adapter'

const ClientContext = createContext<WaftClient | null>(null)

async function createClient(
	onFolderUnavailable?: (name: string) => void
): Promise<WaftClient> {
	return isTauri() ? createTauriClient() : createWasmClient(onFolderUnavailable)
}

/**
 * Starts the core client and provides it to the app. Tests pass `client`
 * directly. `loading` shows while the core starts (the browser downloads and
 * compiles it), and `failed` replaces the app if it can't start.
 * `onFolderUnavailable` hears when a browser receive saves to Downloads because
 * the remembered folder can't be used.
 */
export function CoreProvider({
	client,
	children,
	onFolderUnavailable,
	loading = null,
	failed = (error) => (
		<main
			role="alert"
			className="grid min-h-dvh place-items-center p-6 text-center"
		>
			<p>Waft couldn't start: {error}</p>
		</main>
	),
}: {
	client?: WaftClient
	children: ReactNode
	onFolderUnavailable?: (name: string) => void
	loading?: ReactNode
	failed?: (error: string) => ReactNode
}) {
	const [state, setState] = useState<
		{ client: WaftClient } | { error: string } | null
	>(client ? { client } : null)

	useEffect(() => {
		if (client) return
		createClient(onFolderUnavailable).then(
			(c) => {
				// pnpm bench start reads this: how long a cold start takes to a working core.
				performance.mark('waft:core-ready')
				setState({ client: c })
			},
			(e) => setState({ error: errorMessage(e) })
		)
	}, [client, onFolderUnavailable])

	if (!state) return loading
	if ('error' in state) return failed(state.error)
	return (
		<ClientContext.Provider value={state.client}>
			{children}
		</ClientContext.Provider>
	)
}

export function useClient(): WaftClient {
	const client = useContext(ClientContext)
	if (!client) throw new Error('useClient needs a <CoreProvider>')
	return client
}

type EventData<K extends CoreEvent['kind']> = Extract<
	CoreEvent,
	{ kind: K }
>['data']

/** Calls `listener` for every core event while the component is mounted. */
export function useCoreEvents(listener: (event: CoreEvent) => void) {
	const client = useClient()
	const [latest] = useState(() => ({ current: listener }))
	latest.current = listener
	useEffect(
		() => client.onEvent((event) => latest.current(event)),
		[client, latest]
	)
}

type Snapshot<T> = { data?: T; error?: string }
type Start<T> = (
	client: WaftClient,
	set: (next: Snapshot<T>) => void,
	get: () => Snapshot<T>
) => (() => void) | undefined
type Entry = {
	value: Snapshot<unknown>
	listeners: Set<() => void>
	started: boolean
	/** Loads again; a new reader calls it while the first load has failed. */
	retry?: () => void
}

const snapshots = new WeakMap<WaftClient, Map<string, Entry>>()

function entryFor(client: WaftClient, key: string): Entry {
	const entries = snapshots.get(client) ?? new Map<string, Entry>()
	snapshots.set(client, entries)
	const entry = entries.get(key) ?? {
		value: {},
		listeners: new Set(),
		started: false,
	}
	entries.set(key, entry)
	return entry
}

/** Starts the value `key` of `client` unless it runs already. */
function started<T>(client: WaftClient, key: string, start: Start<T>): Entry {
	const entry = entryFor(client, key)
	if (!entry.started) {
		entry.started = true
		entry.retry = start(
			client,
			(next) => {
				entry.value = next
				for (const l of entry.listeners) l()
			},
			() => entry.value as Snapshot<T>
		)
	}
	return entry
}

/**
 * One value per client and `key`: its first reader starts it, and it stays
 * current for the client's life, so every screen reads the same copy at once
 * instead of asking the core again. `start` must be module-level.
 */
function useSnapshot<T>(key: string, start: Start<T>): Snapshot<T> {
	const client = useClient()
	const entry = entryFor(client, key)
	const subscribe = useCallback(
		(listener: () => void) => {
			const e = started(client, key, start)
			e.listeners.add(listener)
			// Opening a screen again retries a load that failed, as before #537.
			if (e.value.error !== undefined && e.value.data === undefined) e.retry?.()
			return () => {
				entry.listeners.delete(listener)
			}
		},
		[client, key, entry, start]
	)
	return useSyncExternalStore(subscribe, () => entry.value as Snapshot<T>)
}

const liveStarts = new Map<string, Start<unknown>>()

/** Loads with `load`, then follows the core's `kind` events. One per kind. */
function liveStart<T>(
	kind: CoreEvent['kind'],
	load: (client: WaftClient) => Promise<T>
): Start<T> {
	const known = liveStarts.get(kind)
	if (known) return known as Start<T>
	const start: Start<T> = (client, set, get) => {
		client.onEvent((event) => {
			if (event.kind === kind) set({ data: event.data as T })
		})
		const fetch = () =>
			load(client).then(
				// An event that came first is newer than the load's answer.
				(value) => set({ data: get().data ?? value }),
				(e) => set({ ...get(), error: errorMessage(e) })
			)
		fetch()
		return fetch
	}
	liveStarts.set(kind, start as Start<unknown>)
	return start
}

/**
 * Loads a value once per client and keeps it current from the core's `kind`
 * events. `data` is undefined until the first load.
 */
export function useLive<K extends CoreEvent['kind'], T extends EventData<K>>(
	kind: K,
	load: (client: WaftClient) => Promise<T>
) {
	return useSnapshot(kind, liveStart(kind, load))
}

/**
 * Loads with `load`, then again when `relevant` of the settings changes or an
 * event `reloadOn` says so. A later load's answer wins over an earlier one.
 */
function reloading<T>(
	load: (client: WaftClient) => Promise<T>,
	relevant: (settings: Settings) => unknown[],
	reloadOn?: CoreEvent['kind']
): Start<T> {
	return (client, set, get) => {
		let asked = 0
		const reload = () => {
			const n = ++asked
			load(client).then(
				(data) => n === asked && set({ data }),
				(e) =>
					n === asked &&
					get().data === undefined &&
					set({ error: errorMessage(e) })
			)
		}
		const settings = started(
			client,
			'settings',
			liveStart('settings', loadSettings)
		)
		const key = () => {
			const s = settings.value.data as Settings | undefined
			return s && JSON.stringify(relevant(s))
		}
		let last = key()
		settings.listeners.add(() => {
			const next = key()
			if (next === last) return
			// The first settings to arrive are what this first load already saw.
			const first = last === undefined
			last = next
			if (!first) reload()
		})
		if (reloadOn)
			client.onEvent((event) => {
				if (event.kind === reloadOn) reload()
			})
		reload()
		return reload
	}
}

const loadSettings = (c: WaftClient) => c.getSettings()
const loadContacts = (c: WaftClient) => c.listContacts()
const loadNearby = (c: WaftClient) => c.listNearby()
const loadOutbox = (c: WaftClient) => c.listOutbox()
const loadDropFolders = (c: WaftClient) => c.listDropFolders()
const loadDropFolderPending = (c: WaftClient) => c.listDropFolderPending()
const loadHistory = (c: WaftClient) =>
	c.listHistory() as Promise<HistoryEntry[]>

export const useSettings = () =>
	useLive('settings', loadSettings as (c: WaftClient) => Promise<Settings>)
export const useContacts = () => useLive('contacts', loadContacts)
export const useNearby = () => useLive('nearby', loadNearby)
export const useOutbox = () => useLive('outbox', loadOutbox)
export const useDropFolders = () => useLive('dropFolders', loadDropFolders)
/** New Drop folder files waiting a moment before they go; Unsend skips one. */
export const useDropFolderPending = () =>
	useLive('dropFolderPending', loadDropFolderPending)
export const useHistory = () => useLive('history', loadHistory)
const loadPlaced = (c: WaftClient) => c.listActivity()
/** Where each send and receive is now, as the core joined it. */
export const usePlaced = () => useLive('activity', loadPlaced)
const loadNearbyUnavailable = (c: WaftClient) => c.nearbyUnavailable()
/** Why Nearby can't run here, or null while it runs. */
export const useNearbyUnavailable = () =>
	useLive('nearbyUnavailable', loadNearbyUnavailable).data ?? null

const myDeviceStart = reloading(
	(c) => c.myDevice(),
	(s) => [s.deviceName]
)

/** This device's id and name; the name follows Settings. */
export const useMyDevice = () =>
	useSnapshot<Awaited<ReturnType<WaftClient['myDevice']>>>(
		'myDevice',
		myDeviceStart
	).data

const holdingStart = reloading<Holding>(
	(c) => c.holding(),
	(s) => [
		s.holdForMyDevices,
		s.holdForContacts,
		s.holdLimitBytes,
		s.holdKeepDays,
		s.heldDir,
	],
	'held'
)

/**
 * What this device holds for others, with its usage. Reloads when a held send
 * comes or goes and when a holding setting changes. `available` is false on
 * phones, tablets and the browser: only desktops hold.
 */
export const useHolding = () => useSnapshot('holding', holdingStart).data

/**
 * The update, shared by the launch notice and Settings. The shell keeps it
 * current: it checks every few hours (Android: on coming back on screen once
 * the last check is that old) and tells of what it finds. Null until it
 * answers, where nothing is checked (a browser tab, a Play or App Store
 * install), or when the feed can't be reached: then `failed` is true until a
 * check answers. `checkNow` asks the feed at once ("Check now") and rejects
 * when it can't.
 */
export function useUpdate() {
	const client = useClient()
	const [update, setUpdate] = useState<UpdateInfo | null>(null)
	const [failed, setFailed] = useState(false)
	useEffect(() => {
		if (!IS_TAURI) return
		let current = true
		const stop = client.onUpdate((found) => {
			if (!current) return
			setUpdate(found)
			setFailed(false)
		})
		void client.checkForUpdate(false).then(
			(found) => current && setUpdate((now) => now ?? found),
			() => current && setFailed(true)
		)
		return () => {
			current = false
			stop()
		}
	}, [client])
	const checkNow = useCallback(async () => {
		try {
			const found = await client.checkForUpdate(true)
			setUpdate(found)
			setFailed(false)
			return found
		} catch (e) {
			setFailed(true)
			throw e
		}
	}, [client])
	return [update, checkNow, failed] as const
}
