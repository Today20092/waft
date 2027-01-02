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
import { RelayList } from './RelayList'

afterEach(cleanup)

const field = () => screen.getByLabelText<HTMLInputElement>('Relay address')

function add(url: string) {
	fireEvent.change(field(), { target: { value: url } })
	fireEvent.click(screen.getByRole('button', { name: 'Add' }))
}

function Saved({ first }: { first: string[] }) {
	const [relays, setRelays] = useState(first)
	return <RelayList relays={relays} onChange={async (r) => setRelays(r)} />
}

it('adds, shows and removes relays', async () => {
	render(<Saved first={['https://one.example/']} />)
	add('https://two.example/')
	expect(await screen.findByText('https://two.example')).toBeTruthy()
	expect(field().value).toBe('')
	fireEvent.click(
		screen.getByRole('button', { name: 'Remove https://one.example/' })
	)
	await waitFor(() =>
		expect(screen.queryByText('https://one.example')).toBeNull()
	)
	await waitFor(() =>
		expect(document.activeElement).toBe(
			screen.getByRole('list', { name: 'Your relays' })
		)
	)
})

it('keeps the next address typed while the first saves', async () => {
	render(<Saved first={[]} />)
	add('https://one.example/')
	fireEvent.change(field(), { target: { value: 'https://two.example/' } })
	await act(async () => {})
	expect(screen.getByText('https://one.example')).toBeTruthy()
	expect(field().value).toBe('https://two.example/')
})

it('says why an address was refused and keeps it to fix', async () => {
	const onChange = vi.fn(async () => {
		throw new Error("That isn't a relay's address.")
	})
	render(<RelayList relays={[]} onChange={onChange} />)
	add('relay')
	const alert = await screen.findByText("That isn't a relay's address.")
	expect(field().value).toBe('relay')
	expect(field().getAttribute('aria-invalid')).toBe('true')
	expect(field().getAttribute('aria-describedby')).toBe(alert.id)
	fireEvent.change(field(), { target: { value: 'https://r.example' } })
	expect(field().getAttribute('aria-invalid')).toBeNull()
})
