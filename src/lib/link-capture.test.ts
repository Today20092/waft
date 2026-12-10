import { afterEach, expect, test, vi } from 'vitest'
import { captureLink, takeCapturedLink } from './link-capture'

const store = new Map<string, string>()
vi.stubGlobal('sessionStorage', {
	getItem: (key: string) => store.get(key) ?? null,
	setItem: (key: string, value: string) => store.set(key, value),
	removeItem: (key: string) => store.delete(key),
})

afterEach(() => {
	store.clear()
	takeCapturedLink()
})

const page = (url: string) => {
	const u = new URL(url)
	return { pathname: u.pathname, hash: u.hash, href: u.href }
}

test('takes a share link out of the address bar at once, and hands it over once', () => {
	const hist = { state: null, replaceState: vi.fn() }
	captureLink(page('https://usewaft.app/receive#secret'), hist)
	expect(hist.replaceState).toHaveBeenCalledWith(null, '', '/receive')
	expect(takeCapturedLink()).toBe('https://usewaft.app/receive#secret')
	expect(takeCapturedLink()).toBeNull()
})

test('a reload before the core starts still finds the link', () => {
	captureLink(page('https://usewaft.app/request#tok'), {
		state: null,
		replaceState: () => {},
	})
	// The reloaded page's memory is empty; session storage kept it.
	expect(store.get('waft.externalLink')).toBe('https://usewaft.app/request#tok')
})

test('leaves other pages and bare paths alone', () => {
	const hist = { state: null, replaceState: vi.fn() }
	captureLink(page('https://usewaft.app/receive'), hist)
	captureLink(page('https://usewaft.app/history#x'), hist)
	expect(hist.replaceState).not.toHaveBeenCalled()
	expect(takeCapturedLink()).toBeNull()
})
