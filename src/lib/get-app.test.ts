import { describe, expect, it } from 'vitest'
import { appLink, detectOs } from './get-app'

describe('detectOs', () => {
	it.each([
		['Mozilla/5.0 (Windows NT 10.0; Win64; x64)', 0, 'windows'],
		['Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5)', 0, 'macos'],
		// An iPad asking for the desktop site.
		['Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5)', 5, 'ios'],
		['Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)', 5, 'ios'],
		['Mozilla/5.0 (Linux; Android 15; SM-S931B)', 5, 'android'],
		['Mozilla/5.0 (X11; Linux x86_64)', 0, 'linux'],
		['Mozilla/5.0 (X11; CrOS x86_64 14541.0.0)', 0, 'linux'],
		['curl/8.0', 0, null],
	])('reads %s', (ua, touch, os) => {
		expect(detectOs(ua, touch)).toBe(os)
	})
})

describe('appLink', () => {
	it('turns a usewaft.app link into the same waft:// link', () => {
		expect(appLink('https://usewaft.app/receive#abc')).toBe(
			'waft://receive#abc'
		)
		expect(appLink(' https://usewaft.app/request#t-1 ')).toBe(
			'waft://request#t-1'
		)
		expect(appLink('https://usewaft.app/pair#inv')).toBe('waft://pair#inv')
	})

	it('leaves anything else alone', () => {
		expect(appLink('abc')).toBeUndefined()
		expect(appLink('https://evil.example/receive#abc')).toBeUndefined()
		expect(appLink('https://usewaft.app/receive#')).toBeUndefined()
	})
})
