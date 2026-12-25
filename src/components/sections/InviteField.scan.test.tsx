import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { InviteField } from './InviteField'

const camera = vi.hoisted(() => ({
	see: (_text: string) => {},
	refuse: (_error: Error) => {},
	signal: undefined as AbortSignal | undefined,
}))
vi.mock('@/lib/scan', () => ({
	CAN_SCAN: true,
	scanCamera: (
		_video: HTMLVideoElement,
		onText: (text: string) => void,
		signal: AbortSignal
	) => {
		camera.see = onText
		camera.signal = signal
		return new Promise<void>((_, reject) => {
			camera.refuse = reject
		})
	},
}))

const OWN = 'https://usewaft.app/pair#mine'
const THEIRS = 'https://usewaft.app/pair#theirs'

function openScanner() {
	const onPair = vi.fn(async () => {})
	render(<InviteField onPair={onPair} exclude={[OWN]} />)
	fireEvent.click(screen.getByRole('button', { name: 'Scan their code' }))
	return onPair
}

describe('scanning a pairing code', () => {
	afterEach(cleanup)

	it('pairs with the scanned link once and turns the camera off', async () => {
		const onPair = openScanner()
		await act(async () => {
			camera.see(THEIRS)
			camera.see(THEIRS)
		})
		expect(onPair.mock.calls).toEqual([[THEIRS]])
		expect(camera.signal?.aborted).toBe(true)
	})

	it('says why another code does nothing, and keeps looking', async () => {
		const onPair = openScanner()
		await act(async () => camera.see('https://example.com'))
		expect(screen.getByText("That isn't a Waft pairing code.")).toBeTruthy()
		await act(async () => camera.see(OWN))
		expect(screen.getByText(/this device's own code/)).toBeTruthy()
		expect(onPair).not.toHaveBeenCalled()
		expect(camera.signal?.aborted).toBe(false)
	})

	it('explains a refused camera and leaves typing open', async () => {
		openScanner()
		await act(async () =>
			camera.refuse(new DOMException('no', 'NotAllowedError'))
		)
		expect(screen.getByText("Waft can't use the camera")).toBeTruthy()
		expect(
			screen.getByRole('button', { name: 'Enter the code instead' })
		).toBeTruthy()
	})
})
