import { isTauri } from '@tauri-apps/api/core'
import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useEffect,
	useState,
} from 'react'
import { IS_ANDROID, IS_TAURI } from '@/lib/platform'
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

async function createClient(): Promise<WaftClient> {
	return isTauri() ? createTauriClient() : createWasmClient()
}

/**
 * Starts the core client and provides it to the app. Tests pass `client`
 * directly. `loading` shows while the core starts (the browser downloads and
 * compiles it), and `failed` replaces the app if it can't start.
 */
export function CoreProvider({
	client,
	children,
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
	loading?: ReactNode
	failed?: (error: string) => ReactNode
}) {
	const [state, setState] = useState<
		{ client: WaftClient } | { error: string } | null
	>(client ? { client } : null)

	useEffect(() => {
		if (client) return
		createClient().then(
			(c) => {
				// pnpm bench start reads this: how long a cold start takes to a working core.
				performance.mark('waft:core-ready')
				setState({ client: c })
			},
			(e) => setState({ error: errorMessage(e) })
		)
	}, [client])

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

/**
 * Loads a value once and keeps it current from the core's `kind` events.
 * `data` is undefined until the first load.
 */
export function useLive<K extends CoreEvent['kind'], T extends EventData<K>>(
	kind: K,
	load: (client: WaftClient) => Promise<T>
) {
	const client = useClient()
	const [data, setData] = useState<T>()
	const [error, setError] = useState<string>()

	useEffect(() => {
		let live = true
		const stop = client.onEvent((event) => {
			if (event.kind === kind) setData(event.data as T)
		})
		load(client).then(
			(value) => live && setData((current) => current ?? value),
			(e) => live && setError(errorMessage(e))
		)
		return () => {
			live = false
			stop()
		}
		// `load` is a module-level function per hook below.
	}, [client, kind, load])

	return { data, error }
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
const loadNearbyUnavailable = (c: WaftClient) => c.nearbyUnavailable()
/** Why Nearby can't run here, or null while it runs. */
export const useNearbyUnavailable = () =>
	useLive('nearbyUnavailable', loadNearbyUnavailable).data ?? null

/** This device's id and name; the name follows Settings. */
export function useMyDevice() {
	const client = useClient()
	const { data: settings } = useSettings()
	const [device, setDevice] =
		useState<Awaited<ReturnType<WaftClient['myDevice']>>>()
	// biome-ignore lint/correctness/useExhaustiveDependencies: refetch when the name setting changes
	useEffect(() => {
		client.myDevice().then(setDevice, () => {})
	}, [client, settings?.deviceName])
	return device
}

/**
 * What this device holds for others, with its usage. Reloads when a held send
 * comes or goes and when a setting changes. `available` is false on phones,
 * tablets and the browser: only desktops hold.
 */
export function useHolding() {
	const client = useClient()
	const { data: settings } = useSettings()
	const [holding, setHolding] = useState<Holding>()
	const [heldChanged, setHeldChanged] = useState(0)
	useCoreEvents((event) => {
		if (event.kind === 'held') setHeldChanged((n) => n + 1)
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: a changed setting or held store changes what is held and its usage.
	useEffect(() => {
		let live = true
		client.holding().then(
			(value) => live && setHolding(value),
			() => {}
		)
		return () => {
			live = false
		}
	}, [client, settings, heldChanged])
	return holding
}

const updateChecks = new WeakMap<WaftClient, Promise<UpdateInfo | null>>()
const checkedAt = new WeakMap<WaftClient, number>()
const RECHECK_MS = 6 * 60 * 60 * 1000

/**
 * The update, shared by the launch notice and Settings. Desktop keeps it
 * current from the shell, which checks every few hours; Android reads the
 * feed once per app run and again when the app returns to the foreground
 * after 6 hours. Null until it answers, where nothing is checked (a
 * browser tab, a Play or App Store install), or when the feed can't be reached.
 * `checkNow` asks the feed at once ("Check now") and rejects when it can't.
 */
export function useUpdate() {
	const client = useClient()
	const [update, setUpdate] = useState<UpdateInfo | null>(null)
	useEffect(() => {
		if (!IS_TAURI) return
		let current = true
		const stop = client.onUpdate((found) => current && setUpdate(found))
		// Android's check is a network call; desktop's only reads the shell's state.
		const run = () => {
			const check = client.checkForUpdate(false).catch(() => null)
			if (IS_ANDROID) {
				updateChecks.set(client, check)
				checkedAt.set(client, Date.now())
			}
			return check
		}
		const show = (check: Promise<UpdateInfo | null>) =>
			void check.then((found) => current && setUpdate((now) => now ?? found))
		show((IS_ANDROID ? updateChecks.get(client) : undefined) ?? run())
		// A phone app can stay open for days: check again when it comes back after a while.
		const onVisible = () => {
			const age = Date.now() - (checkedAt.get(client) ?? 0)
			if (document.visibilityState === 'visible' && age > RECHECK_MS)
				// Replace what the first check showed: it may be days old.
				void run().then((found) => current && found && setUpdate(found))
		}
		if (IS_ANDROID) document.addEventListener('visibilitychange', onVisible)
		return () => {
			current = false
			stop()
			document.removeEventListener('visibilitychange', onVisible)
		}
	}, [client])
	const checkNow = useCallback(async () => {
		const found = await client.checkForUpdate(true)
		if (IS_ANDROID) {
			updateChecks.set(client, Promise.resolve(found))
			checkedAt.set(client, Date.now())
		}
		setUpdate(found)
		return found
	}, [client])
	return [update, checkNow] as const
}
