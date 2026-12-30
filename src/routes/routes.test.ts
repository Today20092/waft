import { render, waitFor } from '@testing-library/react'
import { createElement } from 'react'
import { Outlet, type RouteObject, RouterProvider } from 'react-router-dom'
import { expect, test, vi } from 'vitest'
import headers from '../../site/public/_headers?raw'
import pages from '../../site/scripts/app-pages.json'
import { router } from './routes'

vi.mock('@/components/layouts/RootLayout', () => ({ RootLayout: Outlet }))
vi.mock('./send', () => ({ SendPage: () => null }))

// '/' is the website's home page, the panel is the Mac's own window and the gallery is dev-only.
const NOT_ON_SITE = ['', 'panel', '__ux', '*']

const paths = (routes: RouteObject[], parent = ''): string[] =>
	routes.flatMap(({ path = '', children }) => {
		const full = `${parent}/${path}`.replace(/^\/+|\/+$/g, '')
		return children ? paths(children, full) : [full]
	})

test('the website serves the app at every screen, so a reload stays there (#908)', () => {
	const screens = paths(router.routes)
		.filter((path) => !NOT_ON_SITE.includes(path))
		.map((path) => path.replace(/\/\*$/, ''))
	expect([...pages].sort()).toEqual(screens.sort())
})

test('every app address on the website has the strict security headers', () => {
	const rule = (page: string) =>
		headers.split(`\n/${page}\n`)[1]?.split(/\n(?! )/)[0]
	const strict = rule('receive')
	expect(strict).toContain('X-Frame-Options: DENY')
	expect(strict).toContain("frame-ancestors 'none'")
	expect(strict).toMatch(/script-src 'self' 'wasm-unsafe-eval' https:\S+;/)
	for (const page of pages) expect(rule(page), page).toBe(strict)
})

test('Send leaves / to the website, and keeps who to send to', async () => {
	render(createElement(RouterProvider, { router }))
	await router.navigate('/', { state: { sendTo: 'ana' } })
	await waitFor(() => expect(router.state.location.pathname).toBe('/send'))
	expect(router.state.location.state).toEqual({ sendTo: 'ana' })
})
