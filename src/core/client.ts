import { t } from '@/i18n'
import { en } from '@/i18n/en'
import type { commands } from './bindings'
import type { CoreError, CoreEvent, ExternalItems, UpdateInfo } from './types'

type Commands = typeof commands

/** What a generated command resolves to once the `{ status }` wrapper is gone. */
type Unwrapped<R> = R extends { status: 'ok'; data: infer T }
	? T
	: R extends { status: 'error' }
		? never
		: R

/**
 * The one interface the UI talks to. Method names and argument types come from
 * the Rust commands (see `bindings.ts`); failures reject with a {@link WaftError}.
 */
export type WaftClient = {
	[K in keyof Commands]: (
		...args: Parameters<Commands[K]>
	) => Promise<Unwrapped<Awaited<ReturnType<Commands[K]>>>>
} & {
	/** Calls `listener` with every core event. Returns the unsubscribe function. */
	onEvent(listener: (event: CoreEvent) => void): () => void
	/**
	 * Calls `listener` with items dropped on the window or shared from another
	 * app (the shell's `ExternalItems`; `to` is a device picked in Android's
	 * share sheet). Returns the unsubscribe function.
	 */
	onExternalItems(listener: (shared: ExternalItems) => void): () => void
	/**
	 * Calls `listener` with each `waft://` link opened from outside (a scanned
	 * QR code). Call rendered after committing its route or dialog.
	 */
	onExternalLink(
		listener: (url: string, rendered?: () => void) => void
	): () => void
	/**
	 * Calls `listener` each time the desktop update changes: found,
	 * downloaded, failed. Returns the unsubscribe function.
	 */
	onUpdate(listener: (update: UpdateInfo) => void): () => void
	/**
	 * Calls `listener` when Android or the user stops this phone's offline
	 * network outside the app. Returns the unsubscribe function.
	 */
	onHotspotStopped(listener: () => void): () => void
}

/** A failed core call. `error.kind` says what went wrong. */
export class WaftError extends Error {
	readonly error: CoreError

	constructor(error: CoreError) {
		super(describeError(error))
		this.name = 'WaftError'
		this.error = error
	}
}

/** One sentence per error kind, from `error.*` in `notify.en.json`, which
 * notifications use too. */
export function describeError(error: CoreError): string {
	const { kind, ...vars } = error
	const key = `error.${kind}`
	// A kind the UI doesn't know yet (a newer core) still gets a message.
	if (!(key in en)) return 'Something went wrong.'
	return capitalize(t(key as keyof typeof en, vars))
}

/** Wraps a rejected core call as a {@link WaftError}; anything else (a wasm
 * crash, a bug in the page) passes through unchanged. */
export function asWaftError(thrown: unknown): unknown {
	const isCoreError =
		typeof thrown === 'object' &&
		thrown !== null &&
		typeof (thrown as { kind?: unknown }).kind === 'string'
	return isCoreError ? new WaftError(thrown as CoreError) : thrown
}

/** A message for any thrown value, for toasts and inline errors. */
export function errorMessage(thrown: unknown): string {
	if (thrown instanceof Error) return thrown.message
	return 'Something went wrong.'
}

function capitalize(text: string): string {
	return text.charAt(0).toUpperCase() + text.slice(1)
}

/** Strips the generated `{ status }` wrapper, throwing a {@link WaftError} on failure. */
export function unwrap(result: unknown): unknown {
	const status = (result as { status?: unknown } | null)?.status
	// A plain result may have its own `status` (DropFolder does).
	if (status === 'error')
		throw new WaftError((result as { error: CoreError }).error)
	if (status === 'ok' && 'data' in (result as object))
		return (result as { data: unknown }).data
	return result
}
