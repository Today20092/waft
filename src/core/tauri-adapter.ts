import { commands, events } from './bindings'
import { unwrap, type WaftClient } from './client'
import type { CoreEvent } from './types'

/** The desktop and Android client: generated Tauri commands and events. */
export function createTauriClient(): WaftClient {
	const methods = Object.fromEntries(
		Object.entries(commands).map(([name, command]) => [
			name,
			async (...args: unknown[]) =>
				unwrap(
					await (command as (...a: unknown[]) => Promise<unknown>)(...args)
				),
		])
	)
	return {
		...(methods as Omit<WaftClient, 'onEvent'>),
		onEvent(listener) {
			const stop = events.coreUpdate.listen((event) =>
				listener(event.payload as CoreEvent)
			)
			return () => {
				stop.then((unlisten) => unlisten())
			}
		},
	}
}
