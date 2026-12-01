import { commands } from './bindings'
import { type WaftClient, WaftError } from './client'
import type { CoreError, CoreEvent } from './types'

/** The shape of `crates/waft-web`'s `WaftCore` as wasm-bindgen exports it. */
type WasmCore = {
	call(command: string, args: unknown[]): Promise<unknown>
	subscribe(listener: (event: CoreEvent) => void): void
}

type WasmModule = {
	default: (input?: unknown) => Promise<unknown>
	WaftCore: { start(): Promise<WasmCore> }
}

/** Where the web build serves the wasm-bindgen output. */
const MODULE_URL = `${import.meta.env.BASE_URL}wasm/waft_web.js`

/** The browser client: the same core compiled to wasm, same command names. */
export async function createWasmClient(): Promise<WaftClient> {
	// TODO(waft): a `pnpm build:wasm` script (cargo build + wasm-bindgen into public/wasm).
	const wasm = (await import(/* @vite-ignore */ MODULE_URL)) as WasmModule
	await wasm.default()
	const core = await wasm.WaftCore.start()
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
