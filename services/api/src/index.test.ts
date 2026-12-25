import assert from 'node:assert/strict'
import { createHmac } from 'node:crypto'
import type { DatabaseSync } from 'node:sqlite'
import { beforeEach, test } from 'node:test'
import worker, { type Env, MAX_WEBHOOK_BYTES } from './index.ts'
import {
	dayOf,
	FEEDBACK_PER_DAY,
	MAX_PENDING,
	replyMarker,
	VERSIONS_PER_DAY,
} from './logic.ts'
import { testD1 } from './test-d1.ts'

// #358: register saves a row for 270 days, so the push routes are capped per IP like /ping.
test('push routes answer 429 once the IP is over its limit, before touching D1', async () => {
	const keys: string[] = []
	const env = {
		PUSH_LIMIT: {
			limit: async ({ key }: { key: string }) => {
				keys.push(key)
				return { success: false }
			},
		},
		DB: new Proxy({}, { get: () => assert.fail('D1 used') }),
	} as unknown as Env
	for (const path of ['/push/register', '/push/unregister', '/push/wake']) {
		const res = await worker.fetch(
			new Request(`https://api.usewaft.app${path}`, {
				method: 'POST',
				headers: { 'cf-connecting-ip': '203.0.113.7' },
				body: '{}',
			}),
			env,
			{} as ExecutionContext
		)
		assert.equal(res.status, 429, path)
	}
	// #437: wakes have their own bucket, so they can't starve registers on a shared IP.
	assert.deepEqual(keys, [
		'register:203.0.113.7',
		'register:203.0.113.7',
		'wake:203.0.113.7',
	])
})

const SECRET = 'webhook-secret'
const TOKEN = '0b9f6c1e-1f1a-4c8e-9a51-6f4f0d8e2a11'
const open = { limit: async () => ({ success: true }) }

let db: DatabaseSync
let env: Env
let sent: { to: string }[]
let emailFails: boolean

beforeEach(() => {
	const d1 = testD1()
	db = d1.db
	sent = []
	emailFails = false
	env = {
		DB: d1.DB,
		EMAIL: {
			send: async (m: { to: string }) => {
				if (emailFails) throw new Error('email down')
				sent.push(m)
			},
		},
		FEEDBACK_LIMIT: open,
		PING_LIMIT: open,
		INBOX_AUTHOR: 'Today20092,github-actions[bot]',
		INBOX_REPO: 'Today20092/waft-feedback',
		WEBHOOK_SECRET: SECRET,
	} as unknown as Env
})

const call = (
	path: string,
	init: RequestInit<IncomingRequestCfProperties> = {}
) =>
	worker.fetch(new Request(`https://api.usewaft.app${path}`, init), env, {
		waitUntil: () => {},
	} as unknown as ExecutionContext)

const signed = (payload: string, event = 'issues') =>
	call('/github', {
		method: 'POST',
		headers: {
			'x-github-event': event,
			'x-hub-signature-256': `sha256=${createHmac('sha256', SECRET).update(payload).digest('hex')}`,
		},
		body: payload,
	})

const closed = JSON.stringify({
	action: 'closed',
	issue: {
		title: '[idea] dark mode',
		body: `Please.\n${replyMarker(TOKEN)}`,
		state_reason: 'completed',
		user: { login: 'github-actions[bot]' },
	},
})

const saveReply = () =>
	db
		.prepare('INSERT INTO replies (token, email, created) VALUES (?, ?, ?)')
		.run(TOKEN, 'someone@example.com', 1)

const replies = () =>
	(db.prepare('SELECT COUNT(*) AS n FROM replies').get() as { n: number }).n

test('/github refuses an oversized body before checking it, and malformed JSON', async () => {
	const big = await signed('x'.repeat(MAX_WEBHOOK_BYTES + 1))
	assert.equal(big.status, 413)
	assert.equal((await signed('{not json')).status, 400)
	assert.equal((await signed('{"action":"closed"}')).status, 400)
	assert.equal((await signed('null')).status, 400)
	const forged = await call('/github', {
		method: 'POST',
		headers: { 'x-github-event': 'issues', 'x-hub-signature-256': 'sha256=00' },
		body: closed,
	})
	assert.equal(forged.status, 401)
})

test('/github emails once per closed issue, even when deliveries race or repeat', async () => {
	saveReply()
	const results = await Promise.all([
		signed(closed),
		signed(closed),
		signed(closed),
	])
	assert.deepEqual(
		results.map((r) => r.status),
		[200, 200, 200]
	)
	assert.equal(sent.length, 1)
	assert.equal(sent[0].to, 'someone@example.com')
	assert.equal(replies(), 0, 'the address is gone')
	assert.equal(await (await signed(closed)).text(), 'already sent')
	assert.equal(sent.length, 1)
})

test('/github keeps the address when the email fails, so a redelivery can send it', async () => {
	saveReply()
	emailFails = true
	assert.equal((await signed(closed)).status, 502)
	assert.equal(replies(), 1)
	emailFails = false
	assert.equal(await (await signed(closed)).text(), 'sent')
	assert.equal(sent.length, 1)
	assert.equal(replies(), 0)
})

const report = (extra: Record<string, unknown> = {}) =>
	call('/feedback', {
		method: 'POST',
		headers: { 'cf-connecting-ip': '203.0.113.7' },
		body: JSON.stringify({
			kind: 'bug',
			source: 'app',
			message: 'It broke',
			...extra,
		}),
	})

const pending = () =>
	(db.prepare('SELECT COUNT(*) AS n FROM pending').get() as { n: number }).n

test('/feedback queues the issue and the reply address together', async () => {
	const res = await report({ email: 'someone@example.com' })
	assert.equal(res.status, 200)
	assert.equal(pending(), 1)
	assert.equal(replies(), 1)
	const { issue } = db.prepare('SELECT issue FROM pending').get() as {
		issue: string
	}
	const { token } = db.prepare('SELECT token FROM replies').get() as {
		token: string
	}
	assert.ok(issue.includes(token), 'the queued issue carries the saved token')

	// If the queue insert fails, the address isn't kept either.
	db.exec(
		"CREATE TRIGGER no_queue BEFORE INSERT ON pending BEGIN SELECT RAISE(ABORT, 'queue down'); END"
	)
	await assert.rejects(report({ email: 'other@example.com' }))
	assert.equal(replies(), 1)
})

test('/feedback stops at the global daily cap and at a full queue', async () => {
	db.prepare('INSERT INTO feedback_daily (day, n) VALUES (?, ?)').run(
		dayOf(new Date()),
		FEEDBACK_PER_DAY - 1
	)
	assert.equal((await report()).status, 200)
	const over = await report()
	assert.equal(over.status, 429)
	assert.deepEqual(await over.json(), { error: 'slow_down' })
	assert.equal(pending(), 1)

	db.exec('DELETE FROM feedback_daily')
	const insert = db.prepare(
		'INSERT INTO pending (issue, created) VALUES (?, 0)'
	)
	for (let i = pending(); i < MAX_PENDING; i++) insert.run('{}')
	assert.equal((await report()).status, 429)
	assert.equal(pending(), MAX_PENDING)
})

const slots = () =>
	(
		db.prepare('SELECT SUM(n) AS n FROM feedback_daily').get() as {
			n: number | null
		}
	).n ?? 0

test('/feedback gives the daily slot back when the report was not filed (#726)', async (t) => {
	const once = db.prepare('INSERT INTO feedback_daily (day, n) VALUES (?, ?)')
	once.run(dayOf(new Date()), FEEDBACK_PER_DAY - 1)
	// The queue refuses it.
	db.exec(
		"CREATE TRIGGER no_queue BEFORE INSERT ON pending BEGIN SELECT RAISE(ABORT, 'queue down'); END"
	)
	await assert.rejects(report())
	assert.equal(slots(), FEEDBACK_PER_DAY - 1)

	// GitHub refuses it, or can't be reached.
	env.GITHUB_TOKEN = 'token'
	let answer = async () => new Response('down', { status: 500 })
	t.mock.method(globalThis, 'fetch', () => answer())
	assert.equal((await report({ email: 'someone@example.com' })).status, 502)
	assert.equal(slots(), FEEDBACK_PER_DAY - 1)
	assert.equal(replies(), 0, 'no address kept for a report nobody has')
	answer = async () => {
		throw new Error('unreachable')
	}
	assert.equal((await report()).status, 502)
	assert.equal(slots(), FEEDBACK_PER_DAY - 1)

	// The last slot is still there for the try that works, and then it is used.
	answer = async () => new Response('{}', { status: 201 })
	assert.equal((await report()).status, 200)
	assert.equal(slots(), FEEDBACK_PER_DAY)
	assert.equal((await report()).status, 429)
})

const ping = (version: string, platform = 'windows') =>
	call('/ping', {
		method: 'POST',
		headers: { 'cf-connecting-ip': '203.0.113.7' },
		body: JSON.stringify({
			platform,
			version,
			new_week: false,
			ok: 1,
			failed: 0,
			direct: 1,
			relay: 0,
			localsend: 0,
			wormhole: 0,
			bytes_direct: 0,
			bytes_relay: 0,
		}),
	})

test('/ping takes a bounded number of versions a day; the rest count as other', async () => {
	for (let i = 0; i < VERSIONS_PER_DAY; i++)
		assert.equal((await ping(`0.${i}.0`)).status, 200)
	assert.equal((await ping('9.9.9')).status, 200)
	assert.equal((await ping('9.9.8')).status, 200)
	// A version already counted today still gets its own row.
	assert.equal((await ping('0.1.0')).status, 200)
	const rows = db
		.prepare('SELECT version, devices FROM daily ORDER BY version')
		.all() as { version: string; devices: number }[]
	assert.equal(rows.length, VERSIONS_PER_DAY + 1)
	assert.equal(rows.find((r) => r.version === 'other')?.devices, 2)
	assert.equal(rows.find((r) => r.version === '0.1.0')?.devices, 2)
})

test('/health answers 200 while D1 works and 503 when it does not', async () => {
	const res = await call('/health')
	assert.equal(res.status, 200)
	assert.deepEqual(await res.json(), { ok: true })
	assert.equal(res.headers.get('Cache-Control'), 'no-store')
	env.DB = {
		prepare: () => ({
			first: async () => {
				throw new Error('d1 down')
			},
		}),
	} as unknown as D1Database
	const down = await call('/health')
	assert.equal(down.status, 503)
	assert.deepEqual(await down.json(), { ok: false })
})

test('/ping counts arrivals and /stats shows the share within each time (#325)', async (t) => {
	const day = 86_400_000
	const today = Date.UTC(2026, 11, 20, 12)
	t.mock.timers.enable({ apis: ['Date'], now: today - day })
	Object.assign(globalThis, {
		caches: { default: { match: async () => undefined, put: async () => {} } },
	})
	t.after(() => Reflect.deleteProperty(globalThis, 'caches'))
	const ping = async (counts: Record<string, number>) => {
		const body = JSON.stringify({
			platform: 'android',
			version: '0.17.0',
			new_week: false,
			ok: 0,
			failed: 0,
			direct: 0,
			relay: 0,
			localsend: 0,
			wormhole: 0,
			bytes_direct: 0,
			bytes_relay: 0,
			...counts,
		})
		assert.equal((await call('/ping', { method: 'POST', body })).status, 200)
	}
	const arrival = async () => {
		const res = await call('/stats')
		return ((await res.json()) as { arrival: unknown }).arrival
	}

	// An app from before the counts: nothing to divide by, so no rate.
	await ping({})
	t.mock.timers.setTime(today)
	const none = { minute: null, hour: null, day: null, week: null }
	assert.deepEqual(await arrival(), { sends: 0, viaHolder: 0, within: none })

	t.mock.timers.setTime(today - day)
	const first = { delivered_1m: 1, delivered_1h: 2, delivered_24h: 3 }
	await ping({ ...first, delivered_7d: 4, undelivered: 1, via_holder: 2 })
	await ping({ delivered_24h: 3, delivered_7d: 5, via_holder: 1 })
	t.mock.timers.setTime(today)
	assert.deepEqual(await arrival(), {
		sends: 10,
		viaHolder: 3,
		within: { minute: 0.1, hour: 0.2, day: 0.6, week: 0.9 },
	})
})

test('/releases serves the notes the board workflow sent, shaped like GitHub', async (t) => {
	Object.assign(globalThis, {
		caches: { default: { match: async () => undefined, put: async () => {} } },
	})
	t.after(() => Reflect.deleteProperty(globalThis, 'caches'))
	env.SYNC_SECRET = 'sync'
	const sent = await call('/github-data', {
		method: 'POST',
		headers: { authorization: 'Bearer sync' },
		body: JSON.stringify({
			issues: [],
			stars: 1,
			releases: [
				{
					version: '0.17.0',
					published: '2026-12-25T09:24:30Z',
					prerelease: false,
					body: "## What's new\n\n- A thing.",
					assets: [],
				},
				// Sent before notes were included: nothing to show.
				{ version: '0.16.2', published: '2026-12-22T04:38:51Z', assets: [] },
			],
		}),
	})
	assert.equal(sent.status, 200)
	const res = await call('/releases')
	assert.equal(res.headers.get('access-control-allow-origin'), '*')
	assert.deepEqual(await res.json(), [
		{
			tag_name: 'v0.17.0',
			prerelease: false,
			draft: false,
			published_at: '2026-12-25T09:24:30Z',
			body: "## What's new\n\n- A thing.",
		},
	])
})
