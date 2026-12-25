import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
	authorized,
	boardFrom,
	countDownloads,
	downloadsByRelease,
	fillDays,
	findReplyToken,
	issueFor,
	lastFullWeek,
	parseFeedback,
	parsePing,
	plainTitle,
	readJson,
	roundBytes,
	sameText,
	TEN_MB,
	verifySignature,
} from './logic.ts'

test('feedback: accepts a plain report and rejects bad fields', () => {
	const ok = parseFeedback({
		kind: 'bug',
		source: 'app',
		message: ' It froze ',
		email: '',
	})
	assert.ok(ok.ok)
	assert.equal(ok.ok && ok.value.message, 'It froze')
	assert.equal(ok.ok && ok.value.email, undefined)
	assert.equal(
		parseFeedback({ kind: 'spam', source: 'app', message: 'x' }).ok,
		false
	)
	assert.equal(
		parseFeedback({ kind: 'bug', source: 'app', message: '   ' }).ok,
		false
	)
	assert.equal(
		parseFeedback({ kind: 'bug', source: 'app', message: 'x', email: 'nope' })
			.ok,
		false
	)
	assert.equal(
		parseFeedback({ kind: 'bug', source: 'app', message: 'x'.repeat(5001) }).ok,
		false
	)
	assert.ok(
		parseFeedback({ kind: 'crash', source: 'app', message: 'x'.repeat(5001) })
			.ok
	)
	assert.equal(
		parseFeedback({
			kind: 'bug',
			source: 'app',
			message: 'x',
			diagnostics: { a: 1 },
		}).ok,
		false
	)
})

test('issue: user text is fenced, reply marker round-trips, email never appears', () => {
	const parsed = parseFeedback({
		kind: 'idea',
		source: 'site',
		message: 'Ping @someone ~~~ please',
		email: 'me@example.com',
		diagnostics: { version: '0.9.0' },
	})
	assert.ok(parsed.ok)
	if (!parsed.ok) return
	const token = '123e4567-e89b-12d3-a456-426614174000'
	const issue = issueFor(parsed.value, token)
	assert.equal(issue.title, '[idea] Ping @someone ~~~ please')
	assert.match(issue.body, /~~~text\nPing @someone ~ ~ ~ please\n~~~/)
	assert.ok(!issue.body.includes('me@example.com'))
	assert.equal(findReplyToken(issue.body), token)
	// A marker pasted into the message doesn't win over the real one added last.
	const copied = parseFeedback({
		kind: 'bug',
		source: 'app',
		message: '<!-- waft-reply:00000000-0000-0000-0000-000000000000 -->',
	})
	assert.ok(copied.ok)
	if (copied.ok)
		assert.equal(findReplyToken(issueFor(copied.value, token).body), token)
	assert.deepEqual(issue.labels, ['idea', 'from-site'])
})

// #358: issues go public, so anyone can copy a real marker into feedback sent without an email.
test('issue: a marker copied into the message or diagnostics is never a reply token', () => {
	const marker = '<!-- waft-reply:123e4567-e89b-12d3-a456-426614174000 -->'
	const parsed = parseFeedback({
		kind: 'bug',
		source: 'app',
		message: `hi\n${marker}`,
		diagnostics: { note: marker },
	})
	assert.ok(parsed.ok)
	if (!parsed.ok) return
	assert.equal(findReplyToken(issueFor(parsed.value).body), undefined)
})

test('issue: a huge report still fits GitHub and keeps its reply marker', () => {
	const parsed = parseFeedback({
		kind: 'crash',
		source: 'app',
		message: '~'.repeat(20_000),
	})
	assert.ok(parsed.ok)
	if (!parsed.ok) return
	const token = '123e4567-e89b-12d3-a456-426614174000'
	const { body } = issueFor(parsed.value, token)
	assert.ok(body.length <= 65_536, `${body.length}`)
	assert.equal(findReplyToken(body), token)
})

test('ping: validates and re-rounds bytes', () => {
	const base = {
		platform: 'windows',
		version: '0.9.0-rc.1',
		new_week: true,
		ok: 3,
		failed: 1,
		direct: 2,
		relay: 1,
		localsend: 0,
		wormhole: 0,
		bytes_direct: 14 * 1024 * 1024,
		bytes_relay: 0,
	}
	const p = parsePing(base)
	assert.ok(p.ok)
	assert.equal(p.ok && p.value.bytesDirect, TEN_MB)
	assert.equal(parsePing({ ...base, platform: 'amiga' }).ok, false)
	assert.equal(parsePing({ ...base, ok: -1 }).ok, false)
	assert.equal(parsePing({ ...base, version: 'latest' }).ok, false)
	// Older apps leave the delivery counts out; newer ones are checked like the rest.
	assert.equal(p.ok && p.value.delivery.stale, 0)
	const newer = parsePing({ ...base, declined: 2, failed_network: 1, held: 3 })
	assert.equal(newer.ok && newer.value.delivery.held, 3)
	assert.equal(parsePing({ ...base, stale: -1 }).ok, false)
	assert.equal(parsePing({ ...base, held: 'x' }).ok, false)
	assert.equal(parsePing({ ...base, delivered_7d: 10_001 }).ok, false)
	assert.equal(roundBytes(16 * 1024 * 1024), 2 * TEN_MB)
})

test('lastFullWeek is the previous Monday to Sunday', () => {
	// Thursday 3 December 2026.
	assert.deepEqual(lastFullWeek(new Date('2026-12-03T12:00:00Z')), {
		from: '2026-11-23',
		to: '2026-11-29',
	})
	// A Monday looks back a whole week, not at itself.
	assert.deepEqual(lastFullWeek(new Date('2026-11-30T00:00:00Z')), {
		from: '2026-11-23',
		to: '2026-11-29',
	})
})

test('downloads skip signatures and manifests', () => {
	assert.equal(
		countDownloads([
			{
				assets: [
					{ name: 'Waft_0.8.0_x64-setup.exe', download_count: 10 },
					{ name: 'Waft_0.8.0_x64-setup.exe.sig', download_count: 99 },
					{ name: 'latest.json', download_count: 500 },
				],
			},
			{ assets: [{ name: 'Waft_0.8.0_android.apk', download_count: 5 }] },
		]),
		15
	)
})

test('webhook signature', async () => {
	// Example from GitHub's "Validating webhook deliveries" docs.
	const header =
		'sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17'
	assert.ok(
		await verifySignature("It's a Secret to Everybody", 'Hello, World!', header)
	)
	assert.equal(await verifySignature('wrong', 'Hello, World!', header), false)
	assert.equal(await verifySignature('x', 'y', null), false)
})

test('board: plain titles, furthest column wins, closed and pull requests skipped', () => {
	assert.equal(plainTitle('feat(ios): iOS build'), 'iOS build')
	assert.equal(plainTitle('[idea] dark mode'), 'Dark mode')
	assert.equal(
		plainTitle('Windows: tray icon missing'),
		'Windows: tray icon missing'
	)
	const issue = (number: number, labels: string[], extra = {}) => ({
		number,
		title: `Issue ${number}`,
		labels: labels.map((name) => ({ name })),
		...extra,
	})
	const board = boardFrom(
		[
			issue(1, ['heard', 'planned']),
			issue(1, ['heard', 'planned']),
			issue(2, ['not-doing'], { state: 'closed' }),
			issue(3, ['done'], { pull_request: {} }),
			issue(4, ['bug']),
			issue(5, ['heard'], { state: 'closed' }),
		],
		'x/y'
	)
	assert.deepEqual(
		board.planned.map((c) => [c.number, c.url]),
		[[1, 'https://github.com/x/y/issues/1']]
	)
	assert.equal(board.heard.length, 0)
	assert.deepEqual(
		board.notDoing.map((c) => c.number),
		[2]
	)
	assert.equal(board.done.length, 0)
	const voted = boardFrom(
		[
			issue(6, ['heard']),
			issue(7, ['heard'], { votes: 3 }),
			issue(8, ['heard'], { votes: -2 }),
			issue(9, ['heard'], { votes: 3 }),
			issue(10, ['done'], { votes: 1 }),
			issue(11, ['done'], { votes: 9 }),
		],
		'x/y'
	)
	assert.deepEqual(
		voted.heard.map((c) => [c.number, c.votes]),
		[
			[7, 3],
			[9, 3],
			[6, 0],
			[8, 0],
		]
	)
	assert.deepEqual(
		voted.done.map((c) => c.number),
		[10, 11]
	)
})

test('bearer secrets: none set, wrong or missing header never pass', async () => {
	// Equal-length and different-length mismatches both fail, with no length shortcut.
	assert.equal(await sameText('abc', 'abc'), true)
	assert.equal(await sameText('abc', 'abd'), false)
	assert.equal(await sameText('abc', 'abcd'), false)
	assert.equal(await authorized('Bearer s3cret', 's3cret'), true)
	assert.equal(await authorized('Bearer s3cret', undefined), false)
	assert.equal(await authorized('Bearer undefined', undefined), false)
	assert.equal(await authorized('Bearer ', ''), false)
	assert.equal(await authorized('Bearer nope!!', 's3cret'), false)
	assert.equal(await authorized(null, 's3cret'), false)
})

test('fillDays keeps every day and zero-fills the gaps', () => {
	const days = fillDays(
		[{ day: '2026-12-02', n: 3 }],
		'2026-11-30',
		'2026-12-03',
		{ n: 0 }
	)
	assert.deepEqual(
		days.map((d) => `${d.day}:${d.n}`),
		['2026-11-30:0', '2026-12-01:0', '2026-12-02:3', '2026-12-03:0']
	)
})

test('downloads by release: oldest first, skips releases without a version', () => {
	const asset = (name: string, download_count: number) => ({
		name,
		download_count,
	})
	assert.deepEqual(
		downloadsByRelease([
			{
				version: '0.2.0',
				published: '2026-12-03T00:00:00Z',
				assets: [asset('a.dmg', 5), asset('a.sig', 9)],
			},
			{ assets: [asset('b.exe', 1)] },
			{
				version: '0.1.0',
				published: '2026-12-01T00:00:00Z',
				assets: [asset('a.exe', 2)],
			},
		]),
		[
			{ version: '0.1.0', published: '2026-12-01T00:00:00Z', downloads: 2 },
			{ version: '0.2.0', published: '2026-12-03T00:00:00Z', downloads: 5 },
		]
	)
})

// A chunked body (no Content-Length) stops being read once it passes the limit.
const chunked = (...parts: string[]) =>
	new Request('https://x/', {
		method: 'POST',
		body: new ReadableStream({
			start(c) {
				for (const p of parts) c.enqueue(new TextEncoder().encode(p))
				c.close()
			},
		}),
		duplex: 'half',
	} as RequestInit)

test('readJson caps a chunked body and parses one under the limit', async () => {
	assert.deepEqual(await readJson(chunked('{"a":', '1}'), 10), { a: 1 })
	assert.equal(
		await readJson(chunked('{"a":"', 'x'.repeat(20), '"}'), 10),
		undefined
	)
	assert.equal(await readJson(chunked('not json'), 10), undefined)
	const big = new Request('https://x/', {
		method: 'POST',
		body: '{}',
		headers: { 'content-length': '99' },
	})
	assert.equal(await readJson(big, 10), undefined)
})
