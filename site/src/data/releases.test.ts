import assert from 'node:assert/strict'
import { test } from 'node:test'
import { downloadsOf, parseNotes } from './releases.ts'

test('reads only the bullets under "What\'s new"', () => {
	const body = [
		"## What's new",
		'',
		'- Faces can be animals.',
		'- Smaller Android download.',
		'',
		'## Signing',
		'- Windows installers are unsigned.',
		'',
		"## What's Changed",
		'* feat(ui): faces by @someone',
	].join('\r\n')
	assert.deepEqual(parseNotes(body), [
		'Faces can be animals.',
		'Smaller Android download.',
	])
})

test('a release without the heading has no notes', () => {
	assert.deepEqual(parseNotes("## What's Changed\n* fix: a thing"), [])
})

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
