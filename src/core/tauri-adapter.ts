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
		onEvent(listener) {
			const stop = events.coreUpdate.listen((event) =>
				listener(event.payload as CoreEvent)
			)
			return () => {
				stop.then((unlisten) => unlisten())
			}
		},
		onExternalItems(listener) {
			const stop = events.externalItems.listen((event) =>
				listener(event.payload)
			)
			return () => {
				stop.then((unlisten) => unlisten())
			}
		},
		onExternalLink(listener) {
			const stop = events.externalLink.listen((event) =>
				listener(event.payload)
			)
			return () => {
				stop.then((unlisten) => unlisten())
			}
		},
		onUpdate(listener) {
			const stop = events.updateChanged.listen((event) =>
				listener(event.payload)
			)
			return () => {
				stop.then((unlisten) => unlisten())
			}
		},
	}
}
