import assert from 'node:assert/strict'
import { test } from 'node:test'
import { parseNotes } from './releases.ts'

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
