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
		...(methods as Omit<
			WaftClient,
			'onEvent' | 'onExternalItems' | 'onExternalLink' | 'onUpdate'
		>),
		onEvent: (listener) =>
			follow(events.coreUpdate, (payload) => listener(payload as CoreEvent)),
		onExternalItems: (listener) => follow(events.externalItems, listener),
		onExternalLink: (listener) => follow(events.externalLink, listener),
		onUpdate: (listener) => follow(events.updateChanged, listener),
	}
}

/** Passes each payload of a Tauri event to `listener`; returns the unsubscribe. */
function follow<T>(
	event: {
		listen: (handler: (e: { payload: T }) => void) => Promise<() => void>
	},
	listener: (payload: T) => void
) {
	const stop = event.listen((e) => listener(e.payload))
	return () => {
		stop.then((unlisten) => unlisten())
	}
}
