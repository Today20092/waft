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
		Object.keys(commands).map((name) => [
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
		...(methods as Omit<WaftClient, 'onEvent'>),
		onEvent(listener) {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
	}
}
