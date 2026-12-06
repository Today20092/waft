import { expect, it } from 'vitest'
import { wifiQr } from './wifi-qr'

it('writes a WPA network with its password', () => {
	expect(
		wifiQr({ ssid: 'AndroidShare_1234', password: 'abc12345', wpa3Only: false })
	).toBe('WIFI:T:WPA;S:AndroidShare_1234;P:abc12345;;')
})

it('escapes the characters the format reserves', () => {
	expect(wifiQr({ ssid: 'a;b,c', password: 'p:"\\', wpa3Only: true })).toBe(
		'WIFI:T:SAE;S:a\\;b\\,c;P:p\\:\\"\\\\;;'
	)
})

it('leaves the password out of an open network', () => {
	expect(wifiQr({ ssid: 'open', password: null, wpa3Only: false })).toBe(
		'WIFI:T:nopass;S:open;;'
	)
})
