import { describe, expect, it } from 'vitest'
import { t } from '.'

describe('t', () => {
	it('fills placeholders', () => {
		expect(t('sendScreen.sendToOne', { name: 'Sam' })).toBe('Send to Sam')
	})

	it('picks the plural form from count', () => {
		expect(t('sendScreen.items', { count: 1 })).toBe('1 item')
		expect(t('sendScreen.items', { count: 3 })).toBe('3 items')
	})

	it('leaves unknown placeholders visible', () => {
		expect(t('contacts.sendTo')).toBe('Send to {name}')
	})
})
