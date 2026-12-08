import {
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { version } from '../../../package.json'
import { useWhatsNew, WhatsNewProvider } from './WhatsNewSheet'

const releases = [
	{
		tag_name: `v${version}`,
		prerelease: version.includes('-'),
		draft: false,
		published_at: '2026-12-07T12:00:00Z',
		body: "## What's new\n\n- Send with a link before you've paired.",
	},
]

function Opener() {
	const open = useWhatsNew()
	return (
		<button type="button" onClick={open}>
			open
		</button>
	)
}

const openSheet = () => {
	render(
		<WhatsNewProvider>
			<Opener />
		</WhatsNewProvider>
	)
	fireEvent.click(screen.getByRole('button', { name: 'open' }))
}

afterEach(() => {
	cleanup()
	vi.unstubAllGlobals()
})

describe('What’s new sheet', () => {
	it('shows this version’s notes, marked as the one you have', async () => {
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => Response.json(releases))
		)
		openSheet()
		expect(
			await screen.findByText("Send with a link before you've paired.")
		).not.toBeNull()
		expect(screen.getByText('You have this')).not.toBeNull()
	})

	it('says so when this version has no notes yet', async () => {
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => Response.json([]))
		)
		openSheet()
		expect(
			await screen.findByText('No notes for this version yet.')
		).not.toBeNull()
	})

	it('says when it can’t load, and loads on Try again', async () => {
		const fetch = vi
			.fn()
			.mockRejectedValueOnce(new TypeError('offline'))
			.mockResolvedValueOnce(Response.json(releases))
		vi.stubGlobal('fetch', fetch)
		openSheet()
		fireEvent.click(await screen.findByRole('button', { name: 'Try again' }))
		await waitFor(() =>
			expect(
				screen.getByText("Send with a link before you've paired.")
			).not.toBeNull()
		)
		expect(fetch).toHaveBeenCalledTimes(2)
	})
})
