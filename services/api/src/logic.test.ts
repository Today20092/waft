import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
	boardFrom,
	countDownloads,
	findReplyToken,
	issueFor,
	lastFullWeek,
	parseFeedback,
	parsePing,
	plainTitle,
	roundBytes,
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

test('board: plain titles, furthest column wins, pull requests skipped', () => {
	assert.equal(plainTitle('feat(ios): iOS build'), 'iOS build')
	assert.equal(plainTitle('[idea] dark mode'), 'Dark mode')
	assert.equal(plainTitle('Faster relay (paid)'), 'Faster relay (paid)')
	const issue = (number: number, labels: string[], pr = false) => ({
		number,
		title: `Issue ${number}`,
		html_url: `https://github.com/x/y/issues/${number}`,
		labels: labels.map((name) => ({ name })),
		...(pr ? { pull_request: {} } : {}),
	})
	const board = boardFrom([
		issue(1, ['heard', 'planned']),
		issue(1, ['heard', 'planned']),
		issue(2, ['not-doing']),
		issue(3, ['done'], true),
		issue(4, ['bug']),
	])
	assert.deepEqual(
		board.planned.map((c) => c.number),
		[1]
	)
	assert.equal(board.heard.length, 0)
	assert.deepEqual(
		board.notDoing.map((c) => c.number),
		[2]
	)
	assert.equal(board.done.length, 0)
})
