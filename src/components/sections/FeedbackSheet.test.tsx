import {
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { CoreProvider, type WaftClient } from '@/core'
import { version } from '../../../package.json'
import { FeedbackProvider, ReportThis } from './FeedbackSheet'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
}))

// jsdom has no PointerEvent; Base UI's Checkbox builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const client = {
	onEvent: () => () => {},
	diagnostics: async () => ({
		recentErrors: [{ kind: 'network', method: 'relay' }],
		recentMethods: ['relay', 'direct'],
	}),
} as unknown as WaftClient

function renderSheet() {
	render(
		<CoreProvider client={client}>
			<FeedbackProvider>
				<ReportThis what="send" error={{ kind: 'busy' }} />
			</FeedbackProvider>
		</CoreProvider>
	)
}

describe('FeedbackSheet', () => {
	afterEach(() => {
		cleanup()
		vi.unstubAllGlobals()
	})

	it('sends the report as JSON without an unticked diagnostic', async () => {
		const fetch = vi.fn(async () => new Response('{"ok":true}'))
		vi.stubGlobal('fetch', fetch)
		renderSheet()

		fireEvent.click(screen.getByRole('button', { name: 'Report this' }))
		const message = await screen.findByLabelText('Your message')
		fireEvent.change(message, { target: { value: 'It stopped at 50%' } })
		fireEvent.change(screen.getByLabelText('Email (optional)'), {
			target: { value: 'me@example.com' },
		})
		await screen.findByText('Recent error codes')
		fireEvent.click(
			screen.getByRole('checkbox', { name: /How recent transfers connected/ })
		)
		fireEvent.click(screen.getByRole('button', { name: 'Send' }))

		await screen.findByText('Thanks!')
		expect(fetch).toHaveBeenCalledOnce()
		const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit]
		expect(url).toBe('https://api.usewaft.app/feedback')
		const body = JSON.parse(init.body as string)
		expect(body).toEqual({
			kind: 'bug',
			source: 'app',
			message: 'It stopped at 50%',
			email: 'me@example.com',
			diagnostics: {
				appVersion: version,
				platform: expect.any(String),
				recentErrors: 'network (relay)',
				reportedError: 'busy',
			},
		})
	})

	it('prefills the failed transfer and says to wait on a rate limit', async () => {
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => new Response('{"error":"slow_down"}', { status: 429 }))
		)
		renderSheet()
		fireEvent.click(screen.getByRole('button', { name: 'Report this' }))
		const message = (await screen.findByLabelText(
			'Your message'
		)) as HTMLTextAreaElement
		expect(message.value).toMatch(/^Sending failed: /)
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty(
				'disabled',
				false
			)
		)
		fireEvent.click(screen.getByRole('button', { name: 'Send' }))
		await screen.findByText(/Try again in a minute/)
	})
})
