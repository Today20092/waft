import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { useState } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { Drawer, DrawerPopup, DrawerTitle } from '@/components/ui/drawer'

// jsdom lays nothing out, so the test says how tall the sheet is.
let height = 200

// The step is kept below the popup, as the sheets with a form keep theirs.
function Steps() {
	const [step, setStep] = useState(1)
	return (
		<button type="button" onClick={() => setStep((s) => s + 1)}>
			Step {step}
		</button>
	)
}

afterEach(() => {
	cleanup()
	vi.unstubAllGlobals()
	vi.restoreAllMocks()
	Reflect.deleteProperty(HTMLElement.prototype, 'animate')
})

it('a sheet whose content changes step moves to its new height', async () => {
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			disconnect() {}
		}
	)
	vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(
		() => height
	)
	const animate = vi.fn((_frames: unknown, _timing: unknown) => ({
		cancel() {},
	}))
	Object.assign(HTMLElement.prototype, { animate })
	render(
		<Drawer open>
			<DrawerPopup>
				<DrawerTitle>Sheet</DrawerTitle>
				<Steps />
			</DrawerPopup>
		</Drawer>
	)
	const next = await screen.findByRole('button', { name: 'Step 1' })

	// New words at the same height: nothing to move.
	act(() => next.click())
	await screen.findByRole('button', { name: 'Step 2' })
	await act(async () => {})
	expect(animate).not.toHaveBeenCalled()

	height = 320
	act(() => next.click())
	await waitFor(() => expect(animate).toHaveBeenCalledTimes(1))
	expect(animate.mock.calls[0]?.[0]).toMatchObject({
		height: ['200px', '320px'],
	})
})

/** What History and CorePrompts do: two sheets that know nothing of each other. */
function Two({ result, question }: { result: boolean; question: boolean }) {
	const [shown, setShown] = useState({ result, question, detail: true })
	const sheet = (name: keyof typeof shown) => ({
		open: shown[name],
		onOpenChange: (open: boolean) => setShown((s) => ({ ...s, [name]: open })),
	})
	return (
		<>
			<button
				type="button"
				onClick={() =>
					setShown((s) => ({ ...s, result: true, question: true }))
				}
			>
				both
			</button>
			<Drawer question {...sheet('question')}>
				<DrawerPopup>
					<DrawerTitle>question</DrawerTitle>
					<button type="button">Decline</button>
				</DrawerPopup>
			</Drawer>
			<Drawer {...sheet('result')}>
				<DrawerPopup>
					<DrawerTitle>result</DrawerTitle>
					<input aria-label="note" />
					<Drawer {...sheet('detail')}>
						<DrawerPopup>
							<DrawerTitle>detail</DrawerTitle>
						</DrawerPopup>
					</Drawer>
				</DrawerPopup>
			</Drawer>
		</>
	)
}
// By role, so only what a screen reader can reach counts.
const reachable = () =>
	screen.queryAllByRole('dialog').map((d) => d.getAttribute('aria-labelledby'))
const titled = (name: string) => screen.getByText(name).id
const both = () => act(() => screen.getByText('both').click())

it.each([
	['a question over an open sheet', { result: true, question: false }],
	['a sheet that opens under a question', { result: false, question: true }],
])(
	'%s: the question alone is in front, then the sheet is back',
	async (_, first) => {
		render(<Two {...first} />)
		await screen.findAllByRole('dialog')
		if (first.result)
			fireEvent.change(screen.getByLabelText('note'), {
				target: { value: 'kept' },
			})
		both()
		await waitFor(() => expect(reachable()).toEqual([titled('question')]))
		const [question] = screen.getAllByRole('dialog')
		await waitFor(() =>
			expect(question?.contains(document.activeElement)).toBe(true)
		)

		fireEvent.keyDown(document.activeElement ?? document, { key: 'Escape' })
		await waitFor(() => expect(reachable()).toContain(titled('detail')))
		expect(screen.queryByText('question')).toBeNull()
		if (first.result)
			expect(screen.getByLabelText<HTMLInputElement>('note').value).toBe('kept')
	}
)

it('back puts off the question, then closes the sheets under it from the top', async () => {
	const settle = () => act(() => new Promise((r) => setTimeout(r, 700)))
	await settle() // an earlier test's back
	const base = history.state?.waftSheet ?? 0
	render(<Two result question={false} />)
	await waitFor(() => expect(reachable()).toEqual([titled('detail')]))
	both()
	await waitFor(() => expect(reachable()).toEqual([titled('question')]))
	// Let the covered sheets' own back entries go first.
	await settle()
	expect(history.state?.waftSheet).toBe(base + 1)
	act(() => history.back())
	await waitFor(() => expect(screen.queryByText('question')).toBeNull())
	await waitFor(() => expect(reachable()).toEqual([titled('detail')]))

	await settle()
	act(() => history.back())
	await waitFor(() => expect(screen.queryByText('detail')).toBeNull())
	expect(reachable()).toEqual([titled('result')])
})

it('back before a page that opened under two sheets shows closes only the upper one', async () => {
	const settle = () => act(() => new Promise((r) => setTimeout(r, 700)))
	await settle() // an earlier test's back
	render(<Two result question={false} />)
	await waitFor(() => expect(reachable()).toEqual([titled('detail')]))
	history.pushState({ key: 'new' }, '')
	act(() => history.back())
	await waitFor(() => expect(screen.queryByText('detail')).toBeNull())
	await settle()
	expect(reachable()).toEqual([titled('result')])
})

it('a sheet closed by its button on a slow phone leaves the one under it open', async () => {
	const wait = (ms: number) => act(() => new Promise((r) => setTimeout(r, ms)))
	await wait(700) // an earlier test's back
	render(<Two result question={false} />)
	await waitFor(() => expect(reachable()).toEqual([titled('detail')]))
	// The back lands after the app has stopped waiting for it.
	const go = history.go.bind(history)
	vi.spyOn(history, 'go').mockImplementationOnce((steps) => {
		setTimeout(() => go(steps), 400)
	})
	fireEvent.keyDown(document.activeElement ?? document, { key: 'Escape' })
	await waitFor(() => expect(screen.queryByText('detail')).toBeNull())
	await wait(700)
	expect(reachable()).toEqual([titled('result')])
})
