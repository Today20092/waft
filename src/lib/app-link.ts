/** Whether `link` takes files instead of holding some: a request link (#140),
 * or the link of an app that speaks PeerDrop (ADR 0019). */
export function takesFiles(link: string): boolean {
	return isAppLink(link)
		? new URLSearchParams(link.trim().split(/[?#]/).slice(1).join('&')).get(
				'm'
			) === 'push'
		: /\/request#|^waft:\/\/request#/.test(link.trim())
}

/** A link of an app that isn't Waft. */
export function isAppLink(link: string): boolean {
	return link.trim().startsWith('peerdrop://')
}
