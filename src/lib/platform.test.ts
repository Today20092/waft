import { expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false }))

const { isIos } = await import('./platform')

it('takes an iPad asking for the desktop site for iOS, not a Mac', () => {
	const ipad =
		'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'
	expect(isIos(ipad, 5)).toBe(true)
	expect(isIos(ipad, 0)).toBe(false)
	expect(
		isIos('Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)', 5)
	).toBe(true)
	expect(isIos('Mozilla/5.0 (Windows NT 10.0; Win64; x64)', 10)).toBe(false)
})
