import assert from 'node:assert/strict'
import { test } from 'node:test'
import { downloadsOf } from './releases.ts'

test('each platform gets its own file, and missing ones stay missing', () => {
	const asset = (name: string) => ({
		name,
		browser_download_url: `https://x/${name}`,
	})
	assert.deepEqual(
		downloadsOf([
			asset('Waft_1.0_x64-setup.exe'),
			asset('Waft_1.0_x64.msi'),
			asset('waft.apk'),
			asset('latest.json'),
		]),
		{
			windows: 'https://x/Waft_1.0_x64-setup.exe',
			android: 'https://x/waft.apk',
		}
	)
})
