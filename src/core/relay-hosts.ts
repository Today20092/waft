/** `url` without the dot that ends its host name, or as it came if it has none. */
function undotted(url: string): string {
	try {
		const parsed = new URL(url, location.href)
		if (!parsed.hostname.endsWith('.')) return url
		parsed.hostname = parsed.hostname.slice(0, -1)
		return parsed.href
	} catch {
		return url // Not a URL: the browser says so itself.
	}
}

/**
 * Safari refuses the certificate of a host name that ends in a dot, and n0's
 * relays are named that way (`use1-1.relay.n0.iroh.link.`), in iroh's defaults
 * and in every ticket and DNS record (#695).
 *
 * The dot goes only here, where the page opens a connection, and stays in
 * iroh's own addresses: a device that knows one relay by two names connects to
 * it twice, and the relay then stops delivering to the first connection.
 * Call before the wasm core starts.
 */
export function dialRelaysWithoutDot(scope: typeof globalThis = globalThis) {
	const { fetch, WebSocket } = scope
	scope.WebSocket = new Proxy(WebSocket, {
		construct: (target, [url, ...rest], newTarget) =>
			Reflect.construct(target, [undotted(String(url)), ...rest], newTarget),
	})
	// iroh picks its relay by pinging each one, so those requests count too.
	scope.fetch = (input, init) => {
		const url = input instanceof Request ? input.url : String(input)
		const dialled = undotted(url)
		if (dialled === url) return fetch(input, init)
		return fetch(
			input instanceof Request ? new Request(dialled, input) : dialled,
			init
		)
	}
}
