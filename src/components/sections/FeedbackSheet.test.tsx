import {
	act,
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

const platform = vi.hoisted(() => ({ web: false }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_TAURI() {
		return !platform.web
	},
	get IS_WEB() {
		return platform.web
	},
}))

// Each rendered Turnstile widget hands its callback here; a test passes a token.
const widgets = vi.hoisted(() => [] as ((token: string) => void)[])
vi.mock('@/lib/turnstile', () => ({
	loadTurnstile: async () => ({
		render: (_: HTMLElement, options: { callback: (t: string) => void }) => {
			widgets.push(options.callback)
			return String(widgets.length)
		},
		remove: () => {},
	}),
}))

// jsdom has no PointerEvent; Base UI's Checkbox builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const client = {
	onEvent: () => () => {},
	diagnostics: async () => ({
		historyNotSaved: true,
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
		platform.web = false
		widgets.length = 0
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
		await screen.findByText(/History couldn.t be saved/)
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
				recentErrors: 'historyNotSaved, network (relay)',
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
		// A fixed sentence: reason text can quote file names.
		expect(message.value).toBe('Sending failed.')
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty(
				'disabled',
				false
			)
		)
		fireEvent.click(screen.getByRole('button', { name: 'Send' }))
		await screen.findByText(/Try again in a minute/)
	})

	it('in a browser, sends a fresh Turnstile token each time', async () => {
		platform.web = true
		const fetch = vi.fn(async () => new Response('{}', { status: 502 }))
		vi.stubGlobal('fetch', fetch)
		renderSheet()
		fireEvent.click(screen.getByRole('button', { name: 'Report this' }))
		const send = () => screen.getByRole('button', { name: 'Send' })
		await waitFor(() => expect(widgets).toHaveLength(1))
		expect(send()).toHaveProperty('disabled', true)
		act(() => widgets[0]?.('first'))
		fireEvent.click(send())
		await screen.findByText(/Couldn't send/)

		// The used token is gone: Send waits for the remounted widget's new one.
		await waitFor(() => expect(widgets).toHaveLength(2))
		expect(send()).toHaveProperty('disabled', true)
		act(() => widgets[1]?.('second'))
		fireEvent.click(send())
		await waitFor(() => expect(fetch).toHaveBeenCalledTimes(2))
		const tokens = fetch.mock.calls.map(
			(call) =>
				JSON.parse((call as unknown as [string, RequestInit])[1].body as string)
					.turnstile
		)
		expect(tokens).toEqual(['first', 'second'])
	})
})
