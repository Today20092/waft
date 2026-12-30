import { pickBrowserFiles } from '@/lib/browser-files'
import { takeCapturedLink } from '@/lib/link-capture'
import { commands } from './bindings'
import { type BrowserHost, createBrowserHost } from './browser-host'
import { asWaftError, unwrap, type WaftClient, WaftError } from './client'
import { dialRelaysWithoutDot } from './relay-hosts'
import type { CoreEvent, Permissions } from './types'

/** The shape of `crates/waft-web`'s `WaftCore` as wasm-bindgen exports it. */
type WasmCore = {
	call(command: string, args: Record<string, unknown>): Promise<unknown>
	subscribe(listener: (event: CoreEvent) => void): void
	set_in_view(inView: boolean): void
}

type WasmModule = {
	default: (input?: unknown) => Promise<unknown>
	WaftCore: { start(host: BrowserHost): Promise<WasmCore> }
}

/** Where `pnpm build:wasm` puts the wasm-bindgen output (served from `public/`). */
// Absolute, so Vite's dev server serves it as a plain public file instead of
// rejecting a source import from public/.
const MODULE_URL = new URL(
	`${import.meta.env.BASE_URL}wasm/waft_web.js`,
	location.origin
).href

// No Notification API (iOS Safari outside the home screen): nothing to allow.
const browserPermissions = (): Permissions => ({
	notifications: !('Notification' in window)
		? 'granted'
		: ({ granted: 'granted', default: 'ask', denied: 'blocked' } as const)[
				Notification.permission
			],
	localNetwork: null,
	bluetooth: null,
	pushWake: false,
})

const unavailable = (feature: string) =>
	Promise.reject(new WaftError({ kind: 'unimplemented', feature }))

/**
 * The Tauri shell's own commands (not `Core` methods), done by the page in a
 * browser. Every other command goes to the wasm core.
 */
export const browserShell = {
	// A browser doesn't reliably expose the person's system accent.
	deviceAccent: async () => null,
	pickFiles: (media: boolean) => pickBrowserFiles(false, media),
	// The browser sends folders through pickBrowserFiles and saves through
	// File System Access, so there's no folder path to return.
	pickFolder: async () => null,
	revealInFolder: () => unavailable('showing files in a folder'),
	// The page shares through the Web Share API itself (ShareLink).
	shareText: () => unavailable('sharing from here'),
	panel: () => unavailable('the menu bar panel'),
	takeExternalItems: async () => [],
	// A share, pairing or request link opens the page itself (usewaft.app/receive#<ticket>,
	// usewaft.app/pair#<invite>, usewaft.app/request#<device>.<token>). `link-capture`
	// took it out of the address bar at startup; taken once, so a reload doesn't open it again.
	takeExternalLink: async () => {
		const url = takeCapturedLink()
		return url ? { serial: 1, url } : null
	},
	// A browser has no firewall rules of its own.
	firewallBlocksWaft: async () => 'no' as const,
	allowThroughFirewall: () => unavailable('changing the firewall'),
	openFirewallSettings: () => unavailable('changing the firewall'),
	// Only notifications need allowing in a browser, and a page can't open its
	// site settings: a refusal stays blocked until the user changes it there.
	permissions: async () => browserPermissions(),
	askPermission: async () => {
		if ('Notification' in window) await Notification.requestPermission()
		return browserPermissions()
	},
	// Only an Android phone can host the offline network.
	currentHotspot: async () => null,
	startHotspot: () => unavailable('hosting an offline network'),
	stopHotspot: async () => null,
	// The page is always the latest version.
	checkForUpdate: async () => null,
	installUpdate: () => unavailable('updating'),
	// Waft Dev, an Android app, is the only one with a test feed.
	testFeed: async () => null,
	setTestFeed: () => unavailable('a test feed'),
	// A tab can't open itself when the computer starts.
	openAtLogin: async () => false,
	setOpenAtLogin: () => unavailable('opening at login'),
	// Crash notes come from the native shell; the page has none.
	pendingCrash: async () => null,
	dismissCrash: async () => {},
	// The log is a file of the native app.
	recentLog: () => unavailable('sharing the log'),
} satisfies Partial<WaftClient>

let started: Promise<WaftClient> | undefined

/**
 * The browser client: the same core compiled to wasm, same command names.
 * Started once per page: StrictMode runs the start effect twice, and two cores
 * would share one device key while the UI listens to only one of them.
 */
export function createWasmClient(
	onFolderUnavailable?: (name: string) => void
): Promise<WaftClient> {
	started ??= startWasmClient(onFolderUnavailable)
	return started
}

async function startWasmClient(
	onFolderUnavailable?: (name: string) => void
): Promise<WaftClient> {
	dialRelaysWithoutDot()
	// A notification clicked in this page; the launch link is captured apart.
	const links = new Set<(url: string) => void>()
	// The module downloads and compiles while IndexedDB opens and the secrets decrypt.
	const [wasm, host] = await Promise.all([
		(async () => {
			const module = (await import(/* @vite-ignore */ MODULE_URL).catch(() => {
				// Seen by people opening a link: no build commands here. A dev
				// checkout without `pnpm build:wasm` lands here too.
				throw new Error("Waft couldn't download its browser engine.")
			})) as WasmModule
			await module.default()
			return module
		})(),
		createBrowserHost(onFolderUnavailable, (url) => {
			for (const listener of links) listener(url)
		}),
	])
	const core = await wasm.WaftCore.start(host).catch((error: unknown) => {
		throw asWaftError(error)
	})
	const tellInView = () =>
		core.set_in_view(
			document.visibilityState === 'visible' && document.hasFocus()
		)
	window.addEventListener('focus', tellInView)
	window.addEventListener('blur', tellInView)
	document.addEventListener('visibilitychange', tellInView)
	tellInView()
	const listeners = new Set<(event: CoreEvent) => void>()
	core.subscribe((event) => {
		// Kept apart like Tauri's: one throwing listener doesn't stop the rest.
		for (const listener of listeners) {
			try {
				listener(event)
			} catch (error) {
				reportError(error)
			}
		}
	})

	// The generated commands call Tauri's `invoke`; here it reaches the wasm
	// core under the same command name with the same named arguments.
	Object.assign(window, {
		__TAURI_INTERNALS__: {
			invoke: (command: string, args?: Record<string, unknown>) =>
				core.call(command, args ?? {}),
		},
	})
	const methods = Object.fromEntries(
		Object.entries(commands)
			.filter(([name]) => !(name in browserShell))
			.map(([name, command]) => [
				name,
				async (...args: unknown[]) => {
					let result: unknown
					try {
						result = await (command as (...a: unknown[]) => Promise<unknown>)(
							...args
						)
					} catch (error) {
						// Commands that can't fail aren't wrapped in a result.
						throw asWaftError(error)
					}
					return unwrap(result)
				},
			])
	)
	return {
		...(methods as Omit<
			WaftClient,
			| 'onEvent'
			| 'onExternalItems'
			| 'onExternalLink'
			| 'onUpdate'
			| 'onHotspotStopped'
		>),
		...browserShell,
		onEvent(listener) {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		// Drops reach the page directly (useFileDrop); nothing is shared in.
		onExternalItems: () => () => {},
		onExternalLink(listener) {
			links.add(listener)
			const url = takeCapturedLink()
			if (url) listener(url)
			return () => links.delete(listener)
		},
		onUpdate: () => () => {},
		// A browser can't host an offline network.
		onHotspotStopped: () => () => {},
	}
}
