import { describe, expect, it } from 'vitest'
import {
	noteParts,
	parseFixes,
	parseNotes,
	pickReleases,
} from './release-notes'

const release = (tag: string, prerelease: boolean, notes = ['A thing.']) => ({
	tag_name: tag,
	prerelease,
	draft: false,
	published_at: '2026-12-07T12:00:00Z',
	body: `## What's new\n\n${notes.map((n) => `- ${n}`).join('\n')}\n\n## Signing\n- Unsigned.`,
})

describe('parseNotes', () => {
	it('reads only the bullets under "What\'s new"', () => {
		expect(
			parseNotes(
				"## What's new\n\n- Faces can be animals.\n- Smaller download.\n\n## Signing\n- Unsigned."
			)
		).toEqual(['Faces can be animals.', 'Smaller download.'])
	})

	it('a release without the heading has no notes', () => {
		expect(parseNotes("## What's Changed\n* fix: a thing")).toEqual([])
	})

	it('reads fixes from their own section', () => {
		const body =
			"## What's new\n\n- Faces.\n\n## Fixes\n\n- Saves stay safe.\n\n## Signing\n- Unsigned."
		expect(parseNotes(body)).toEqual(['Faces.'])
		expect(parseFixes(body)).toEqual(['Saves stay safe.'])
	})
})

describe('noteParts', () => {
	it('splits out bold, code and links', () => {
		expect(
			noteParts(
				'Tap **Send now**, run `waft`, or see [the site](https://x.y/z).'
			)
		).toEqual([
			{ text: 'Tap ' },
			{ text: 'Send now', kind: 'bold' },
			{ text: ', run ' },
			{ text: 'waft', kind: 'code' },
			{ text: ', or see ' },
			{ text: 'the site', kind: 'link', href: 'https://x.y/z' },
			{ text: '.' },
		])
	})

	it('leaves plain text, stray marks and links that are not https alone', () => {
		for (const line of ['Plain.', '2 ** 3 and a `', '[x](javascript:alert)'])
			expect(noteParts(line)).toEqual([{ text: line }])
	})
})

describe('pickReleases', () => {
	const list = [
		release('v0.10.0-rc.2', true),
		release('v0.10.0-rc.1', true),
		release('v0.9.1', false),
		release('v0.9.0', false),
	]

	it('shows a preview user the previews too, newest first', () => {
		expect(pickReleases(list, '0.10.0-rc.2').map((r) => r.version)).toEqual([
			'0.10.0-rc.2',
			'0.10.0-rc.1',
			'0.9.1',
			'0.9.0',
		])
	})

	it('shows a stable user stable releases only', () => {
		expect(pickReleases(list, '0.9.1').map((r) => r.version)).toEqual([
			'0.9.1',
			'0.9.0',
		])
	})

	it('leaves out drafts and releases without notes', () => {
		const picked = pickReleases(
			[
				{ ...release('v1.0.0', false), draft: true },
				release('v0.9.1', false, []),
				release('v0.9.0', false),
			],
			'0.9.0'
		)
		expect(picked.map((r) => r.version)).toEqual(['0.9.0'])
	})

	it('keeps a release that has only fixes', () => {
		const picked = pickReleases(
			[
				{
					...release('v0.9.1', false, []),
					body: '## Fixes\n- Saves stay safe.',
				},
			],
			'0.9.1'
		)
		expect(picked[0].fixes).toEqual(['Saves stay safe.'])
	})

	it('keeps at most five', () => {
		const many = Array.from({ length: 8 }, (_, i) =>
			release(`v0.${9 - i}.0`, false)
		)
		expect(pickReleases(many, '0.9.0')).toHaveLength(5)
	})
})
