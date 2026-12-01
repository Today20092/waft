import { isTauri } from '@tauri-apps/api/core'
import {
	createContext,
	type ReactNode,
	useContext,
	useEffect,
	useState,
} from 'react'
import { errorMessage, type WaftClient } from './client'
import { createTauriClient } from './tauri-adapter'
import type { CoreEvent, HistoryEntry, Settings } from './types'
import { createWasmClient } from './wasm-adapter'

const ClientContext = createContext<WaftClient | null>(null)

async function createClient(): Promise<WaftClient> {
	return isTauri() ? createTauriClient() : createWasmClient()
}

/** Starts the core client and provides it to the app. Tests pass `client` directly. */
export function CoreProvider({
	client,
	children,
}: {
	client?: WaftClient
	children: ReactNode
}) {
	const [state, setState] = useState<
		{ client: WaftClient } | { error: string } | null
	>(client ? { client } : null)

	useEffect(() => {
		if (client) return
		createClient().then(
			(c) => setState({ client: c }),
			(e) => setState({ error: errorMessage(e) })
		)
	}, [client])

	if (!state) return null
	if ('error' in state) {
		return (
			<main
				role="alert"
				className="grid min-h-dvh place-items-center p-6 text-center"
			>
				<p>Waft couldn't start: {state.error}</p>
			</main>
		)
	}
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
function useLive<K extends CoreEvent['kind'], T extends EventData<K>>(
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
const loadHistory = (c: WaftClient) =>
	c.listHistory() as Promise<HistoryEntry[]>

export const useSettings = () =>
	useLive('settings', loadSettings as (c: WaftClient) => Promise<Settings>)
export const useContacts = () => useLive('contacts', loadContacts)
export const useNearby = () => useLive('nearby', loadNearby)
export const useOutbox = () => useLive('outbox', loadOutbox)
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
