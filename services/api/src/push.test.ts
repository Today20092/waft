import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { beforeEach, test } from 'node:test'
import {
	accessToken,
	type Fetcher,
	forgetAccessToken,
	type PushEnv,
	register,
	unregister,
	WAKE_EVERY_MS,
	wake,
} from './push.ts'

/** D1 over an in-memory SQLite with the real migration. */
function d1() {
	const db = new DatabaseSync(':memory:')
	db.exec(
		readFileSync(
			new URL('../migrations/0004_push.sql', import.meta.url),
			'utf8'
		)
	)
	const prepare = (sql: string) => ({
		bind: (...args: (string | number)[]) => {
			const statement = db.prepare(sql)
			return {
				first: async () => statement.get(...args) ?? null,
				run: async () => statement.run(...args),
			}
		},
	})
	return { db, DB: { prepare } as unknown as D1Database }
}

let env: PushEnv & { db: DatabaseSync }
let publicKey: CryptoKey
/** What the fake Google saw, and how FCM should answer. */
let calls: { url: string; init?: RequestInit }[]
let fcmStatus: number

const fakeGoogle: Fetcher = async (url, init) => {
	calls.push({ url, init })
	if (url === 'https://oauth2.googleapis.com/token')
		return Response.json({ access_token: 'oauth-1', expires_in: 3600 })
	return new Response('{}', { status: fcmStatus })
}

const ID = 'aaaaaaaaaaaaaaaaaaaaaa'
const KEY = 'kkkkkkkkkkkkkkkkkkkkkk'

beforeEach(async () => {
	const pair = (await crypto.subtle.generateKey(
		{
			name: 'RSASSA-PKCS1-v1_5',
			modulusLength: 2048,
			publicExponent: new Uint8Array([1, 0, 1]),
			hash: 'SHA-256',
		},
		true,
		['sign', 'verify']
	)) as CryptoKeyPair
	publicKey = pair.publicKey
	const der = new Uint8Array(
		(await crypto.subtle.exportKey('pkcs8', pair.privateKey)) as ArrayBuffer
	)
	const pem = `-----BEGIN PRIVATE KEY-----\n${Buffer.from(der).toString('base64')}\n-----END PRIVATE KEY-----\n`
	const { db, DB } = d1()
	// A local stub of the Worker secret.
	const FCM_SERVICE_ACCOUNT = JSON.stringify({
		client_email: 'sender@waft-test.iam.gserviceaccount.com',
		private_key: pem,
		project_id: 'waft-test',
	})
	env = { db, DB, FCM_SERVICE_ACCOUNT }
	calls = []
	fcmStatus = 200
	forgetAccessToken()
})

test('register: saves a token, refreshes it with the same key, refuses another key', async () => {
	assert.equal(
		(await register({ id: ID, key: KEY, token: 't1' }, env)).status,
		200
	)
	assert.equal(
		(await register({ id: ID, key: KEY, token: 't2' }, env)).status,
		200
	)
	const taken = await register(
		{ id: ID, key: 'x'.repeat(22), token: 'evil' },
		env
	)
	assert.equal(taken.status, 403)
	const row = env.db.prepare('SELECT token, key_hash FROM push').get() as {
		token: string
		key_hash: string
	}
	assert.equal(row.token, 't2')
	assert.notEqual(row.key_hash, KEY, 'only a hash of the key is kept')
	assert.equal(
		(await register({ id: 'short', key: KEY, token: 't' }, env)).status,
		400
	)
	assert.equal((await register({ id: ID, key: KEY }, env)).status, 400)
})

test('unregister: needs the key', async () => {
	await register({ id: ID, key: KEY, token: 't1' }, env)
	await unregister({ id: ID, key: 'x'.repeat(22) }, env)
	assert.ok(env.db.prepare('SELECT 1 FROM push').get())
	await unregister({ id: ID, key: KEY }, env)
	assert.equal(env.db.prepare('SELECT 1 FROM push').get(), undefined)
})

test('wake: sends one empty high-priority message, then waits a minute', async () => {
	await register({ id: ID, key: KEY, token: 'fcm-token' }, env)
	assert.equal((await wake({ id: ID }, env, fakeGoogle)).status, 200)
	const send = calls.find((c) => new URL(c.url).host === 'fcm.googleapis.com')
	assert.ok(send)
	assert.equal(
		send.url,
		'https://fcm.googleapis.com/v1/projects/waft-test/messages:send'
	)
	assert.equal(
		new Headers(send.init?.headers).get('Authorization'),
		'Bearer oauth-1'
	)
	assert.deepEqual(JSON.parse(String(send.init?.body)), {
		message: {
			token: 'fcm-token',
			data: { wake: '1' },
			android: { priority: 'HIGH', ttl: '300s' },
		},
	})

	const again = await wake({ id: ID }, env, fakeGoogle)
	assert.equal(again.status, 429, 'once a minute per push ID')
	assert.equal(calls.filter((c) => c.url.includes('fcm')).length, 1)

	// A minute later it may wake again.
	env.db.prepare('UPDATE push SET woken = woken - ?').run(WAKE_EVERY_MS)
	assert.equal((await wake({ id: ID }, env, fakeGoogle)).status, 200)
	assert.equal(
		calls.filter((c) => c.url.includes('oauth2')).length,
		1,
		'the OAuth token is cached'
	)
})

test('wake: unknown IDs and dropped tokens are 404, and a dropped token is forgotten', async () => {
	assert.equal((await wake({ id: ID }, env, fakeGoogle)).status, 404)
	assert.equal((await wake({ id: '../x' }, env, fakeGoogle)).status, 400)
	await register({ id: ID, key: KEY, token: 'old' }, env)
	fcmStatus = 404
	assert.equal((await wake({ id: ID }, env, fakeGoogle)).status, 404)
	assert.equal(env.db.prepare('SELECT 1 FROM push').get(), undefined)
	await register({ id: ID, key: KEY, token: 'new' }, env)
	fcmStatus = 500
	assert.equal((await wake({ id: ID }, env, fakeGoogle)).status, 502)
})

test('accessToken: signs an RS256 JWT for the FCM scope', async () => {
	assert.equal(await accessToken(env, fakeGoogle), 'oauth-1')
	const form = new URLSearchParams(String(calls[0].init?.body))
	assert.equal(
		form.get('grant_type'),
		'urn:ietf:params:oauth:grant-type:jwt-bearer'
	)
	const [header, claims, signature] = form.get('assertion')!.split('.')
	const decode = (part: string) => Buffer.from(part, 'base64url')
	assert.deepEqual(JSON.parse(decode(header).toString()), {
		alg: 'RS256',
		typ: 'JWT',
	})
	const body = JSON.parse(decode(claims).toString())
	assert.equal(body.iss, 'sender@waft-test.iam.gserviceaccount.com')
	assert.equal(body.scope, 'https://www.googleapis.com/auth/firebase.messaging')
	assert.equal(body.aud, 'https://oauth2.googleapis.com/token')
	assert.equal(body.exp - body.iat, 3600)
	const valid = await crypto.subtle.verify(
		'RSASSA-PKCS1-v1_5',
		publicKey,
		decode(signature),
		new TextEncoder().encode(`${header}.${claims}`)
	)
	assert.ok(valid)
})
