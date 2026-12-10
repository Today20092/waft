// Takes a share, pairing or request link's secret (`usewaft.app/receive#<ticket>`,
// `/pair#<invite>`, `/request#<token>`) out of the address bar as the page
// starts, before the browser core downloads (#482): the fragment never stays in
// history or on screen, and a reload in the meantime still finds it.

const KEY = 'waft.externalLink'
const PATHS = ['/receive', '/pair', '/request']

let link: string | null = null

/** Moves a link's fragment from `loc` into memory and session storage. Runs once at import. */
export function captureLink(
	loc: Pick<Location, 'pathname' | 'hash' | 'href'> = location,
	hist: Pick<History, 'replaceState' | 'state'> = history
) {
	if (!PATHS.includes(loc.pathname) || loc.hash.length < 2) return
	link = loc.href
	try {
		sessionStorage.setItem(KEY, link)
	} catch {
		// Storage blocked: memory alone lasts until the core takes it.
	}
	hist.replaceState(hist.state, '', loc.pathname)
}

/** The captured link, once: a reload after it was taken doesn't open it again. */
export function takeCapturedLink(): string | null {
	let taken = link
	link = null
	try {
		taken ??= sessionStorage.getItem(KEY)
		sessionStorage.removeItem(KEY)
	} catch {}
	return taken
}

if (typeof location !== 'undefined') captureLink()
