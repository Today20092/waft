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
			| 'onEvent'
			| 'onExternalItems'
			| 'onExternalLink'
			| 'onUpdate'
			| 'onHotspotStopped'
		>),
		onEvent: onCoreUpdate,
		onExternalItems: followItems,
		onExternalLink: followLinks,
		onUpdate: (listener) => follow(events.updateChanged, listener),
		onHotspotStopped: (listener) =>
			follow(events.hotspotStopped, () => listener()),
	}
}

const coreListeners = new Set<(event: CoreEvent) => void>()
let stopCoreUpdates: (() => void) | undefined

/**
 * Every hook's `onEvent` shares one `core-update` IPC listener (like the wasm
 * adapter), opened with the first and closed with the last.
 */
function onCoreUpdate(listener: (event: CoreEvent) => void) {
	// A fresh function each time, so the same listener added twice is removed once per call.
	const entry = (event: CoreEvent) => listener(event)
	coreListeners.add(entry)
	stopCoreUpdates ??= follow(events.coreUpdate, (payload) => {
		// Kept apart: one throwing listener doesn't stop the rest.
		for (const each of coreListeners) {
			try {
				each(payload as CoreEvent)
			} catch (error) {
				reportError(error)
			}
		}
	})
	return () => {
		if (!coreListeners.delete(entry) || coreListeners.size) return
		stopCoreUpdates?.()
		stopCoreUpdates = undefined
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

/** The event only says items wait: taking them is what removes them, so a
 * WebView that is gone can't lose a share. Takes once more after listening,
 * for one that came in between. */
function followItems(listener: Parameters<WaftClient['onExternalItems']>[0]) {
	let active = true
	const take = async () => {
		if (!active) return
		for (const shared of await commands.takeExternalItems()) listener(shared)
	}
	const stop = events.externalItemsWaiting.listen(() => {
		take().catch(reportError)
	})
	stop.then(take).catch(reportError)
	return () => {
		active = false
		void stop.then((unlisten) => unlisten())
	}
}

/** Register first, then read. A tap racing the read can arrive twice.
 * A discarded WebView must leave it pending for its replacement. */
function followLinks(listener: Parameters<WaftClient['onExternalLink']>[0]) {
	let active = true
	let last = 0
	const open = (
		link: Awaited<ReturnType<typeof commands.takeExternalLink>>
	) => {
		if (!active || !link || link.serial <= last) return
		last = link.serial
		listener(link.url, () => {
			if (active && last === link.serial)
				void commands.takeExternalLink(link.serial).then(open, reportError)
		})
	}
	const stop = events.externalLink.listen(({ payload }) => open(payload))
	void stop
		.then(() => (active ? commands.takeExternalLink(null) : null))
		.then(open, reportError)
	return () => {
		active = false
		void stop.then((unlisten) => unlisten())
	}
}
