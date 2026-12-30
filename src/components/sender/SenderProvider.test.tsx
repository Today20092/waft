import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { MemoryRouter, Navigate, Route, Routes } from 'react-router-dom'
import { afterEach, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import { withActivity } from '@/lib/activity-fixture'
import { SenderProvider, useSenderContext } from './SenderProvider'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: false,
	IS_WEB: true,
}))

afterEach(cleanup)

const settle = () => act(async () => {})

function Selection() {
	const { items, link, shareLink } = useSenderContext()
	const [picked, setPicked] = useState(false)
	return (
		<>
			<p>{`Send: ${items.map((i) => i.name).join(', ')}`}</p>
			<button type="button" onClick={() => void shareLink()}>
				{link ? 'Shared' : 'Share'}
			</button>
			<button type="button" onClick={() => setPicked(true)}>
				{picked ? 'Ana picked' : 'Pick Ana'}
			</button>
		</>
	)
}

async function open(path: string) {
	const client = {
		onEvent: () => () => {},
		onExternalItems: () => () => {},
		takeExternalItems: async () => [],
		listTransfers: async () => [],
		listOutbox: async () => [],
		send: vi.fn(async () => ({ transfer: 'link1', queued: [] })),
		cancelTransfer: vi.fn(async () => null),
	}
	render(
		<MemoryRouter initialEntries={[path]}>
			<CoreProvider client={withActivity(client) as unknown as WaftClient}>
				<TransfersProvider>
					<SenderProvider>
						<Routes>
							{/* As in routes.tsx on the web. */}
							<Route path="/" element={<Navigate to="/send" replace />} />
							<Route path="/send" element={<Selection />} />
							<Route path="/request" element={<Selection />} />
							<Route path="/settings" element={<p>Settings</p>} />
						</Routes>
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</MemoryRouter>
	)
	await settle()
	return client
}

const files = (...names: string[]) => ({
	types: ['Files'],
	items: names.map(() => ({ kind: 'file', webkitGetAsEntry: () => null })),
	files: names.map((name) => new File([name], name)),
})

it('takes files dropped on any screen to the Send screen, and adds the next ones', async () => {
	await open('/settings')
	fireEvent.dragEnter(document.body, { dataTransfer: files('a.jpg') })
	expect(screen.getByText('Drop to add').parentElement?.ariaHidden).toBe(
		'false'
	)
	// Not cancelled, the browser would leave Waft to open the file.
	expect(
		fireEvent.drop(document.body, { dataTransfer: files('a.jpg', 'b.mp4') })
	).toBe(false)
	await settle()
	expect(screen.getByText('Send: a.jpg, b.mp4')).toBeTruthy()

	fireEvent.drop(document.body, { dataTransfer: files('c.pdf') })
	await settle()
	expect(screen.getByText('Send: a.jpg, b.mp4, c.pdf')).toBeTruthy()
})

it('keeps what was picked when files are dropped beside a live link, and makes a new link', async () => {
	const client = await open('/send')
	fireEvent.drop(document.body, { dataTransfer: files('a.jpg') })
	await settle()
	fireEvent.click(screen.getByText('Share'))
	await settle()
	expect(screen.getByText('Shared')).toBeTruthy()

	fireEvent.drop(document.body, { dataTransfer: files('b.jpg') })
	await settle()
	expect(screen.getByText('Send: a.jpg, b.jpg')).toBeTruthy()
	// The next link has both; whoever holds the first can still use it.
	expect(screen.getByText('Share')).toBeTruthy()
	expect(client.cancelTransfer).not.toHaveBeenCalled()
})

it.each(['/send', '/request'])(
	'keeps who was picked on %s when more files are dropped',
	async (path) => {
		await open(path)
		fireEvent.click(screen.getByText('Pick Ana'))
		fireEvent.drop(document.body, { dataTransfer: files('a.jpg') })
		await settle()
		expect(screen.getByText('Send: a.jpg')).toBeTruthy()
		expect(screen.getByText('Ana picked')).toBeTruthy()
	}
)
