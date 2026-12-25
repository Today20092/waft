import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { ToastProvider, toastManager } from '@/components/ui/toast'
import type { CoreEvent } from '@/core'
import { cueFor, cueTracker, EventSounds, pairingTracker } from './EventSounds'

const settings = vi.hoisted(() => ({ sounds: true, haptics: true }))
const core = vi.hoisted(() => ({ emit: (_: CoreEvent) => {} }))
vi.mock('@/core', () => ({
	useSettings: () => ({ data: settings }),
	useCoreEvents: (listener: (e: CoreEvent) => void) => {
		core.emit = listener
	},
}))
const cues = vi.hoisted(() => ({ play: vi.fn(), buzz: vi.fn() }))
vi.mock('@/lib/sounds', () => ({
	play: cues.play,
	resumeOnGesture: () => () => {},
}))
vi.mock('@/lib/haptics', () => ({ buzz: cues.buzz }))

// jsdom has no PointerEvent; Base UI's Switch builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const pairRequest = (deviceId: string, incoming: boolean) =>
	({ kind: 'pairRequest', data: { deviceId, incoming } }) as CoreEvent
const contacts = (...ids: string[]) =>
	({ kind: 'contacts', data: ids.map((id) => ({ id })) }) as CoreEvent

const transfer = (change: object) =>
	({ kind: 'transfer', data: { id: 't', change } }) as CoreEvent
const finished = (kind: string) =>
	transfer({ kind: 'finished', outcome: { kind } })
const failed = (reason: string) =>
	transfer({
		kind: 'finished',
		outcome: { kind: 'failed', error: { kind: 'invalidInput', reason } },
	})

describe('event cues', () => {
	it('plays a sound for a send, an arrival, a finish and a failure', () => {
		expect(cueFor(transfer({ kind: 'started', direction: 'send' }))).toEqual({
			sound: 'send',
		})
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: false } } as CoreEvent)
		).toMatchObject({ sound: 'incoming' })
		expect(cueFor(finished('completed'))).toMatchObject({ sound: 'done' })
		expect(cueFor(failed('no route'))).toMatchObject({ sound: 'failed' })
	})

	it('stays quiet for everything else', () => {
		// The offer already played; a receive's start comes just before it.
		expect(
			cueFor(transfer({ kind: 'started', direction: 'receive' }))
		).toBeNull()
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: true } } as CoreEvent)
		).toBeNull()
		// Per recipient: the transfer's own finish covers it.
		expect(
			cueFor(transfer({ kind: 'recipient', state: { kind: 'done' } }))
		).toBeNull()
		expect(cueFor(finished('cancelled'))).toBeNull()
		expect(cueFor(finished('declined'))).toBeNull()
		expect(cueFor(finished('expired'))?.sound).toBeUndefined()
		expect(cueFor({ kind: 'contacts', data: [] } as CoreEvent)).toBeNull()
	})
})

describe('haptic cues', () => {
	it('buzzes for a finish, a failure, a turned-down or expired send and an arrival', () => {
		expect(cueFor(finished('completed'))?.haptic).toBe('success')
		expect(cueFor(failed('no route'))?.haptic).toBe('error')
		expect(cueFor(finished('declined'), true)).toEqual({
			sound: 'failed',
			haptic: 'warning',
		})
		expect(cueFor(finished('heldRemoved'))?.haptic).toBe('error')
		expect(cueFor(finished('heldExpired'))?.haptic).toBe('warning')
		expect(cueFor(finished('expired'))?.haptic).toBe('warning')
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: false } } as CoreEvent)
				?.haptic
		).toBe('impact')
	})

	it('stays still for what the user did and for each recipient', () => {
		expect(cueFor(finished('cancelled'))).toBeNull()
		// I turned the offer down myself.
		expect(cueFor(finished('declined'))).toBeNull()
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: true } } as CoreEvent)
		).toBeNull()
		expect(
			cueFor(transfer({ kind: 'started', direction: 'send' }))?.haptic
		).toBeUndefined()
		expect(
			cueFor(transfer({ kind: 'recipient', state: { kind: 'failed' } }))
		).toBeNull()
	})
})

describe('a decline', () => {
	it('warns for my send turned down, and stays quiet for an offer I turned down', () => {
		const cues = cueTracker()
		const declined = transfer({
			kind: 'finished',
			outcome: { kind: 'declined' },
		})
		cues(transfer({ kind: 'started', direction: 'send' }))
		expect(cues(declined)).toEqual({ sound: 'failed', haptic: 'warning' })
		// Nobody answering is no error either (#773).
		const unanswered = transfer({
			kind: 'finished',
			outcome: { kind: 'failed', error: { kind: 'noAnswer' } },
		})
		expect(cues(unanswered)).toEqual({ sound: 'failed', haptic: 'warning' })
		cues(transfer({ kind: 'started', direction: 'receive' }))
		expect(cues(declined)).toBeNull()
	})
})

describe('tap cues', () => {
	afterEach(() => {
		cleanup()
		vi.clearAllMocks()
		settings.sounds = true
		settings.haptics = true
	})

	const page = () =>
		render(
			<ToastProvider>
				<EventSounds />
				<Switch aria-label="Sounds" />
				<Switch aria-label="Locked" disabled />
				<Button data-tap>Send</Button>
				<Button>Share link</Button>
			</ToastProvider>
		)

	it('ticks and buzzes for a switch and a marked button', () => {
		page()
		fireEvent.click(screen.getByRole('switch', { name: 'Sounds' }))
		fireEvent.click(screen.getByText('Send'))
		expect(cues.play).toHaveBeenCalledTimes(2)
		expect(cues.play).toHaveBeenCalledWith('tap')
		expect(cues.buzz).toHaveBeenCalledTimes(2)
		expect(cues.buzz).toHaveBeenCalledWith('selection')
	})

	it('stays quiet for ordinary buttons, disabled switches and hover', () => {
		page()
		fireEvent.click(screen.getByText('Share link'))
		fireEvent.click(screen.getByRole('switch', { name: 'Locked' }))
		fireEvent.pointerOver(screen.getByText('Send'))
		expect(cues.play).not.toHaveBeenCalled()
		expect(cues.buzz).not.toHaveBeenCalled()
	})

	it('follows the Sounds and Haptics settings on their own', () => {
		settings.sounds = false
		page()
		fireEvent.click(screen.getByText('Send'))
		expect(cues.play).not.toHaveBeenCalled()
		expect(cues.buzz).toHaveBeenCalledWith('selection')
		cleanup()
		vi.clearAllMocks()
		settings.sounds = true
		settings.haptics = false
		page()
		fireEvent.click(screen.getByText('Send'))
		expect(cues.play).toHaveBeenCalledWith('tap')
		expect(cues.buzz).not.toHaveBeenCalled()
	})
})

describe('pairing and error cues', () => {
	afterEach(() => {
		cleanup()
		vi.clearAllMocks()
	})

	it('gives a light tap for a pair request from someone else only', () => {
		expect(cueFor(pairRequest('d', true))).toEqual({ haptic: 'light' })
		expect(cueFor(pairRequest('d', false))).toBeNull()
	})

	it('calls a pairing done once, when the asking device becomes a contact', () => {
		const paired = pairingTracker()
		expect(paired(contacts('a'))).toBe(false)
		expect(paired(pairRequest('b', true))).toBe(false)
		// Some other contact change while pairing still waits.
		expect(paired(contacts('a'))).toBe(false)
		expect(paired(contacts('a', 'b'))).toBe(true)
		expect(paired(contacts('a', 'b'))).toBe(false)
		// A pairing with an existing contact changes nothing in the list.
		expect(
			paired({ kind: 'pairWaiting', data: { deviceId: 'a', code: '1' } })
		).toBe(false)
		expect(paired(contacts('a', 'b'))).toBe(false)
		// A new contact nobody asked to pair with (no pairing waiting).
		expect(paired(contacts('a', 'b', 'c'))).toBe(false)
	})

	it('plays the error cue for an error toast and the success cue for a pairing', () => {
		render(
			<ToastProvider>
				<EventSounds />
			</ToastProvider>
		)
		act(() => {
			toastManager.add({ title: 'Saved', type: 'success' })
		})
		expect(cues.play).not.toHaveBeenCalled()
		act(() => {
			toastManager.add({ title: 'Could not', type: 'error' })
		})
		expect(cues.play).toHaveBeenCalledWith('failed')
		expect(cues.buzz).toHaveBeenCalledWith('error')

		cues.play.mockClear()
		act(() => {
			core.emit(contacts())
			core.emit(pairRequest('b', false))
			core.emit(contacts('b'))
		})
		expect(cues.play).toHaveBeenCalledExactlyOnceWith('done')
		expect(cues.buzz).toHaveBeenCalledWith('success')
	})
})
