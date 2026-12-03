import type { commands } from './bindings'
import type { CoreError, CoreEvent, ExternalItems } from './types'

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
	 * QR code). Returns the unsubscribe function.
	 */
	onExternalLink(listener: (url: string) => void): () => void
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

export function describeError(error: CoreError): string {
	switch (error.kind) {
		case 'notFound':
			return `The ${error.what} no longer exists.`
		case 'invalidInput':
			return capitalize(error.reason)
		case 'unimplemented':
			return `${capitalize(error.feature)} isn't available yet.`
		case 'storage':
			return `Couldn't save: ${error.reason}`
		case 'network':
			return `Network problem: ${error.reason}`
		case 'platform':
			return `Device problem: ${error.reason}`
		case 'notPairable':
			return 'Only Waft devices can be added as contacts.'
		case 'pinRequired':
			return "That device asks for a PIN, which Waft can't send yet."
		case 'busy':
			return 'That device is busy with another transfer. Try again soon.'
		case 'wrongCode':
			return 'That Wormhole code is wrong. Codes work once, so ask for a new one.'
	}
}

/** A message for any thrown value, for toasts and inline errors. */
export function errorMessage(thrown: unknown): string {
	if (thrown instanceof WaftError) return thrown.message
	if (thrown instanceof Error) return thrown.message
	return 'Something went wrong.'
}

function capitalize(text: string): string {
	return text.charAt(0).toUpperCase() + text.slice(1)
}

/** Strips the generated `{ status }` wrapper, throwing a {@link WaftError} on failure. */
export function unwrap(result: unknown): unknown {
	if (result && typeof result === 'object' && 'status' in result) {
		const r = result as
			| { status: 'ok'; data: unknown }
			| { status: 'error'; error: CoreError }
		if (r.status === 'error') throw new WaftError(r.error)
		return r.data
	}
	return result
}
