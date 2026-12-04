import { pickBrowserFiles } from '@/lib/browser-files'
import { commands } from './bindings'
import { type BrowserHost, createBrowserHost } from './browser-host'
import { type WaftClient, WaftError } from './client'
import type { CoreError, CoreEvent } from './types'

/** The shape of `crates/waft-web`'s `WaftCore` as wasm-bindgen exports it. */
type WasmCore = {
	call(command: string, args: unknown[]): Promise<unknown>
	subscribe(listener: (event: CoreEvent) => void): void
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

const unavailable = (feature: string) =>
	Promise.reject(new WaftError({ kind: 'unimplemented', feature }))

/**
 * The Tauri shell's own commands (not `Core` methods), done by the page in a
 * browser. Every other command goes to the wasm core.
 */
export const browserShell = {
	pickFiles: (media: boolean) => pickBrowserFiles(false, media),
	// The browser sends folders through pickBrowserFiles and saves through
	// File System Access, so there's no folder path to return.
	pickFolder: async () => null,
	revealInFolder: () => unavailable('showing files in a folder'),
	takeExternalItems: async () => ({ items: [], to: null }),
	// A share or pairing link opens the page itself (usewaft.app/receive#<ticket>,
	// usewaft.app/pair#<invite>). Taken once: the fragment is cleared so a
	// reload doesn't open it again.
	takeExternalLink: async () => {
		const path = location.pathname
		if ((path !== '/receive' && path !== '/pair') || location.hash.length < 2)
			return null
		const link = location.href
		history.replaceState(history.state, '', location.pathname)
		return link
	},
	// A browser has no firewall rules of its own.
	firewallBlocksWaft: async () => false,
	allowThroughFirewall: () => unavailable('changing the firewall'),
	openFirewallSettings: () => unavailable('changing the firewall'),
	// The page is always the latest version.
	checkForUpdate: async () => null,
	installUpdate: () => unavailable('updating'),
	// A tab can't open itself when the computer starts.
	openAtLogin: async () => false,
	setOpenAtLogin: () => unavailable('opening at login'),
	// Crash notes come from the native shell; the page has none.
	pendingCrash: async () => null,
	dismissCrash: async () => {},
	// The web app never sends the anonymous count (decision 5).
	takeUsageReport: async () => null,
} satisfies Partial<WaftClient>

/** The browser client: the same core compiled to wasm, same command names. */
export async function createWasmClient(): Promise<WaftClient> {
	const wasm = (await import(/* @vite-ignore */ MODULE_URL).catch(() => {
		throw new Error(
			'the browser core is missing. Run `pnpm build:wasm`, then reload.'
		)
	})) as WasmModule
	await wasm.default()
	const core = await wasm.WaftCore.start(await createBrowserHost()).catch(
		(error: CoreError) => {
			throw new WaftError(error)
		}
	)
	const listeners = new Set<(event: CoreEvent) => void>()
	core.subscribe((event) => {
		for (const listener of listeners) listener(event)
	})

	const methods = Object.fromEntries(
		Object.keys(commands)
			.filter((name) => !(name in browserShell))
			.map((name) => [
				name,
				async (...args: unknown[]) => {
					try {
						return await core.call(name, args)
					} catch (error) {
						throw new WaftError(error as CoreError)
					}
				},
			])
	)
	return {
		...(methods as Omit<
			WaftClient,
			'onEvent' | 'onExternalItems' | 'onExternalLink'
		>),
		...browserShell,
		onEvent(listener) {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		// Drops reach the page directly (useFileDrop); nothing is shared in.
		onExternalItems: () => () => {},
		onExternalLink: () => () => {},
	}
}
