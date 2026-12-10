import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { BrowserLinkNotes } from './BrowserLinkNotes'

const platform = vi.hoisted(() => ({ web: true }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_WEB() {
		return platform.web
	},
}))

const download = () =>
	screen.getByRole('link', { name: /Download for|See the apps/ })

describe('BrowserLinkNotes', () => {
	afterEach(() => {
		cleanup()
		platform.web = true
	})

	it('offers the app for this platform in a new tab', () => {
		render(<BrowserLinkNotes direction="download" os="windows" />)
		expect(download().textContent).toContain('Download for Windows')
		expect(download().getAttribute('href')).toBe(
			'https://usewaft.app/#download'
		)
		expect(download().getAttribute('target')).toBe('_blank')
	})

	it('lists the apps on an iPhone, which has none in a store yet', () => {
		render(<BrowserLinkNotes direction="download" os="ios" />)
		expect(download().textContent).toContain('See the apps')
	})

	it('says uploads are slower on a request link and opens it in the app', () => {
		render(
			<BrowserLinkNotes
				direction="upload"
				link="https://usewaft.app/request#tok"
				os="android"
			/>
		)
		expect(screen.getByText('Browser uploads are slower')).toBeTruthy()
		expect(
			screen
				.getByRole('link', { name: 'Open in the Waft app' })
				.getAttribute('href')
		).toBe('waft://request#tok')
	})

	it('asks to keep the tab open while a transfer runs', () => {
		render(
			<BrowserLinkNotes
				direction="download"
				link="https://usewaft.app/receive#abc"
				active
			/>
		)
		expect(screen.getByText(/Keep this tab open/)).toBeTruthy()
		expect(
			screen.queryByRole('link', { name: 'Open in the Waft app' })
		).toBeNull()
	})

	it('shows nothing in the apps', () => {
		platform.web = false
		const { container } = render(<BrowserLinkNotes direction="download" />)
		expect(container.innerHTML).toBe('')
	})
})
