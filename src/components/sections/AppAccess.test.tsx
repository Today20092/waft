import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { AppToken } from '@/core/types'
import { isAppLink, takesFiles } from '@/lib/app-link'
import { AppAccessSettings } from './AppAccess'

// jsdom has no PointerEvent, which the radio's click handler builds.
vi.stubGlobal('PointerEvent', MouseEvent)

const settle = () => act(async () => {})
const press = async (name: string) => {
	fireEvent.click(screen.getByRole('button', { name }))
	await settle()
}
const script: AppToken = {
	id: 'k1',
	label: 'Backup script',
	access: { kind: 'send', folder: 'D:\\Backups' },
	ask: true,
	createdAtMs: 0,
	expiresAtMs: null,
	maxUses: null,
	uses: 0,
}

async function open(tokens: AppToken[] = []) {
	let kept = tokens
	const client = {
		onEvent: () => () => {},
		listAppTokens: async () => kept,
		createAppToken: vi.fn(async (_: object) => {
			kept = [...kept, script]
			return {
				token: script,
				link: 'peerdrop://v2/me?m=push#t=secret',
				legacyLink: 'peerdrop://v1/me?m=push#t=secret',
			}
		}),
		revokeAppToken: vi.fn(async () => {
			kept = []
			return null
		}),
		pickFolder: vi.fn(async () => 'C:\\Photos'),
	}
	render(
		<CoreProvider client={client as unknown as WaftClient}>
			<ToastProvider>
				<AppAccessSettings />
			</ToastProvider>
		</CoreProvider>
	)
	await settle()
	return client
}

describe('App access', () => {
	afterEach(cleanup)

	it('makes a link once the app has a name, and asks first by default', async () => {
		const client = await open()
		expect(screen.getByText('No app has access.')).toBeTruthy()
		await press('Allow an app')
		await press('Make its link')
		expect(client.createAppToken).not.toHaveBeenCalled()
		expect(screen.getByRole('alert').textContent).toContain('Name the app')

		fireEvent.change(screen.getByRole('textbox'), {
			target: { value: ' Backup script ' },
		})
		await press('Make its link')
		expect(client.createAppToken).toHaveBeenCalledWith({
			label: 'Backup script',
			access: { kind: 'send', folder: null },
			ask: true,
			expiresAtMs: expect.any(Number),
			maxUses: null,
		})
		expect(screen.getByText('peerdrop://v2/me?m=push#t=secret')).toBeTruthy()
		await press('Use a v1 link for older apps')
		expect(screen.getByText('peerdrop://v1/me?m=push#t=secret')).toBeTruthy()
		await press('Use a v1 link for older apps')
		expect(screen.getByText('peerdrop://v2/me?m=push#t=secret')).toBeTruthy()
		expect(client.createAppToken).toHaveBeenCalledTimes(1)

		// Closed, the link is gone for good.
		await press('Done')
		await press('Allow an app')
		expect(screen.queryByText(/t=secret/)).toBeNull()
	})

	it('says what the ask switch does as it is set now', async () => {
		await open()
		await press('Allow an app')
		const ask = screen.getByRole('switch', { name: 'Ask me each time' })
		expect(screen.getByText('Nothing is saved until you accept.')).toBeTruthy()
		expect(screen.getByText('30 days · Ask before saving')).toBeTruthy()
		fireEvent.click(ask)
		expect(screen.getByText('30 days · Save automatically')).toBeTruthy()
		expect(screen.getByText('Its files are saved without asking.')).toBeTruthy()
		expect(screen.queryByText('Nothing is saved until you accept.')).toBeNull()
	})

	it('lets an app fetch only what was picked', async () => {
		const client = await open()
		await press('Allow an app')
		fireEvent.change(screen.getByRole('textbox'), { target: { value: 'TV' } })
		fireEvent.click(screen.getByRole('radio', { name: 'Fetch from here' }))
		await press('Make its link')
		expect(screen.getByRole('alert').textContent).toContain('Pick a file')
		await press('Choose a folder')
		expect(screen.getByText('TV · Fetches C:\\Photos')).toBeTruthy()
		expect(screen.queryByText(/Ask before saving/)).toBeNull()
		await press('Make its link')
		expect(client.createAppToken).toHaveBeenCalledWith(
			expect.objectContaining({
				access: { kind: 'fetch', path: 'C:\\Photos' },
				ask: false,
			})
		)
	})

	it('says what each app may do, and takes it back after a yes', async () => {
		const client = await open([script])
		expect(
			screen.getByText('Sends to D:\\Backups · asks each time')
		).toBeTruthy()
		await press('Remove access for Backup script')
		expect(client.revokeAppToken).not.toHaveBeenCalled()
		await press('Remove')
		expect(client.revokeAppToken).toHaveBeenCalledWith('k1')
		expect(screen.getByText('No app has access.')).toBeTruthy()
	})
})

describe('links that take files', () => {
	it('tells them from links that hold some', () => {
		const app = (mode: string) => `peerdrop://v1/abc?a=1.2.3.4:5&m=${mode}#t=x`
		expect(takesFiles(app('push'))).toBe(true)
		expect(takesFiles(app('pull'))).toBe(false)
		expect(takesFiles('https://usewaft.app/request#a.b')).toBe(true)
		expect(takesFiles('waft://request#a.b')).toBe(true)
		expect(takesFiles('https://usewaft.app/receive#a')).toBe(false)
		expect(takesFiles('7-guitarist-revenge')).toBe(false)
		expect(isAppLink(app('push'))).toBe(true)
	})
})
