import { expect, test } from 'vitest'
import { asWaftError, describeError, unwrap, WaftError } from './client'
import type { CoreError } from './types'

test('a rejection that is not a core error passes through unchanged', () => {
	const crash = new WebAssembly.RuntimeError('unreachable')
	expect(asWaftError(crash)).toBe(crash)
	expect(asWaftError('boom')).toBe('boom')
	expect(asWaftError(null)).toBe(null)
})

test('a core error becomes a WaftError', () => {
	const error = asWaftError({ kind: 'busy' })
	expect(error).toBeInstanceOf(WaftError)
	expect((error as WaftError).message).toMatch(/busy/)
})

test('an unknown error kind still gets a message', () => {
	expect(describeError({ kind: 'fromTheFuture' } as unknown as CoreError)).toBe(
		'Something went wrong.'
	)
})

test('unwrap only strips an ok or error wrapper', () => {
	expect(unwrap({ status: 'ok', data: 1 })).toBe(1)
	expect(() => unwrap({ status: 'error', error: { kind: 'busy' } })).toThrow(
		WaftError
	)
	const folder = { status: 'waiting', path: 'x' }
	expect(unwrap(folder)).toBe(folder)
})
