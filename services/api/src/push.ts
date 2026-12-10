// Push wake-up (ADR 0016): a phone registers its push ID with its FCM token, and a
// Contact's Outbox asks to wake that push ID. The wake is an empty high-priority FCM
// data message. No IP addresses are stored and tokens are never logged.
import { FETCH_TIMEOUT_MS } from './logic.ts'

export interface PushEnv {
	DB: D1Database
	/** The service-account key (JSON) with only the FCM sender role. */
	FCM_SERVICE_ACCOUNT: string
}

export type Fetcher = (input: string, init?: RequestInit) => Promise<Response>
export type Result = { status: number; body: unknown }

/** Push IDs and keys: random, URL-safe base64, as the app makes them. */
const ID = /^[A-Za-z0-9_-]{16,64}$/
const MAX_TOKEN = 4096
export const WAKE_EVERY_MS = 60_000
/** FCM treats a token unused for 270 days as stale; so does the daily cron. */
export const STALE_MS = 270 * 86_400_000
const SCOPE = 'https://www.googleapis.com/auth/firebase.messaging'
const TOKEN_URL = 'https://oauth2.googleapis.com/token'

const ok: Result = { status: 200, body: { ok: true } }
const bad = (error: string, status = 400): Result => ({
	status,
	body: { error },
})

function field(body: unknown, name: string): string | undefined {
	const value = (body as Record<string, unknown> | undefined)?.[name]
	return typeof value === 'string' ? value : undefined
}

async function sha256(text: string): Promise<string> {
	const digest = await crypto.subtle.digest(
		'SHA-256',
		new TextEncoder().encode(text)
	)
	return Array.from(new Uint8Array(digest), (b) =>
		b.toString(16).padStart(2, '0')
	).join('')
}

/** Saves or refreshes a push ID's token. Only the key that first registered the ID may change it. */
export async function register(body: unknown, env: PushEnv): Promise<Result> {
	const id = field(body, 'id')
	const key = field(body, 'key')
	const token = field(body, 'token')
	if (!id || !ID.test(id) || !key || !ID.test(key)) return bad('id')
	if (!token || token.length > MAX_TOKEN) return bad('token')
	const row = await env.DB.prepare(
		`INSERT INTO push (id, key_hash, token, updated) VALUES (?1, ?2, ?3, ?4)
		 ON CONFLICT (id) DO UPDATE SET token = ?3, updated = ?4 WHERE key_hash = ?2
		 RETURNING id`
	)
		.bind(id, await sha256(key), token, Date.now())
		.first()
	return row ? ok : bad('key', 403)
}

/** Forgets a push ID's token (Wake by push turned off). The key hash stays until the ID goes
 * stale, so nobody else can claim the ID: Contacts know it. */
export async function unregister(body: unknown, env: PushEnv): Promise<Result> {
	const id = field(body, 'id')
	const key = field(body, 'key')
	if (!id || !ID.test(id) || !key || !ID.test(key)) return bad('id')
	await env.DB.prepare(
		'UPDATE push SET token = NULL WHERE id = ?1 AND key_hash = ?2'
	)
		.bind(id, await sha256(key))
		.run()
	return ok
}

/** Wakes a push ID's phone, at most once a minute. */
export async function wake(
	body: unknown,
	env: PushEnv,
	fetcher: Fetcher = fetch
): Promise<Result> {
	const id = field(body, 'id')
	if (!id || !ID.test(id)) return bad('id')
	const now = Date.now()
	// One conditional update both checks and takes the minute, so two wakes can't race.
	const row = await env.DB.prepare(
		`UPDATE push SET woken = ?2
		 WHERE id = ?1 AND token IS NOT NULL AND woken <= ?3 RETURNING token`
	)
		.bind(id, now, now - WAKE_EVERY_MS)
		.first<{ token: string }>()
	if (!row) {
		const known = await env.DB.prepare(
			'SELECT token IS NOT NULL AS live FROM push WHERE id = ?1'
		)
			.bind(id)
			.first<{ live: number }>()
		return known?.live ? bad('slow_down', 429) : bad('unknown', 404)
	}
	const sent = await sendWake(env, row.token, fetcher)
	if (sent === 'sent') return ok
	if (sent === 'gone') {
		// Only the token that failed: the phone may have registered a new one meanwhile.
		const dropped = await env.DB.prepare(
			`UPDATE push SET token = NULL, woken = 0
			 WHERE id = ?1 AND token = ?2 RETURNING id`
		)
			.bind(id, row.token)
			.first()
		if (dropped) return bad('unknown', 404)
		// The phone registered a new token mid-wake: wake that one instead, once.
		const fresh = await env.DB.prepare('SELECT token FROM push WHERE id = ?1')
			.bind(id)
			.first<{ token: string | null }>()
		if (fresh?.token) {
			const again = await sendWake(env, fresh.token, fetcher)
			if (again === 'sent') return ok
			if (again === 'gone') {
				// That one is dead too: forget it, unless yet another arrived meanwhile.
				await env.DB.prepare(
					'UPDATE push SET token = NULL, woken = 0 WHERE id = ?1 AND token = ?2'
				)
					.bind(id, fresh.token)
					.run()
				return bad('unknown', 404)
			}
		}
	}
	// No wake went out, so give the minute back (the earlier stamp was over a minute old anyway).
	await env.DB.prepare('UPDATE push SET woken = 0 WHERE id = ?1 AND woken = ?2')
		.bind(id, now)
		.run()
	return bad('unavailable', 502)
}

/** An FCM v1 error's FcmError code, and whether a BadRequest detail names the token. */
async function fcmError(
	res: Response
): Promise<{ code?: string; badToken: boolean }> {
	const body = (await res.json().catch(() => undefined)) as
		| {
				error?: {
					details?: {
						errorCode?: unknown
						fieldViolations?: { field?: unknown }[]
					}[]
				}
		  }
		| undefined
	const details = body?.error?.details ?? []
	const code = details.find((d) => d?.errorCode)?.errorCode
	return {
		code: typeof code === 'string' ? code : undefined,
		badToken: details.some((d) =>
			d?.fieldViolations?.some((v) => v?.field === 'message.token')
		),
	}
}

async function sendWake(
	env: PushEnv,
	token: string,
	fetcher: Fetcher,
	retry = true
): Promise<'sent' | 'gone' | 'failed'> {
	try {
		const account = serviceAccount(env)
		const res = await fetcher(
			`https://fcm.googleapis.com/v1/projects/${account.project_id}/messages:send`,
			timed({
				method: 'POST',
				headers: {
					Authorization: `Bearer ${await accessToken(env, fetcher)}`,
					'Content-Type': 'application/json',
				},
				// The only field is a constant: no names, files or sender.
				body: JSON.stringify({
					message: {
						token,
						data: { wake: '1' },
						// Wakes queued while the phone is offline arrive as one.
						android: {
							priority: 'HIGH',
							ttl: '300s',
							collapse_key: 'waft-wake',
						},
					},
				}),
			})
		)
		if (res.ok) return 'sent'
		// A cached OAuth token Google no longer takes: mint a new one, once.
		if (res.status === 401 && retry) {
			forgetAccessToken()
			return await sendWake(env, token, fetcher, false)
		}
		// Only these prove the token dead: UNREGISTERED (404) for an uninstalled app or dropped
		// token, or INVALID_ARGUMENT (400) naming `message.token`. A wrong project
		// (SENDER_ID_MISMATCH) or a bad message body is ours to fix and must keep every token.
		const { code, badToken } = await fcmError(res)
		if (code === 'UNREGISTERED' || (code === 'INVALID_ARGUMENT' && badToken))
			return 'gone'
		console.error('fcm send failed', res.status, code)
		return 'failed'
	} catch (e) {
		console.error('fcm send failed', e instanceof Error ? e.message : 'error')
		return 'failed'
	}
}

interface ServiceAccount {
	client_email: string
	private_key: string
	project_id: string
}

/** The parsed key, kept for the isolate's life; keyed by the secret's text so a new secret is reparsed. */
let account: { raw: string; value: ServiceAccount } | undefined

function serviceAccount(env: PushEnv): ServiceAccount {
	if (account?.raw !== env.FCM_SERVICE_ACCOUNT)
		account = {
			raw: env.FCM_SERVICE_ACCOUNT,
			value: JSON.parse(env.FCM_SERVICE_ACCOUNT) as ServiceAccount,
		}
	return account.value
}

let cached: { token: string; until: number } | undefined
/** The OAuth token being minted, so wakes that arrive together share one request to Google. */
let minting: Promise<string> | undefined

/** Forgets the cached OAuth token (tests). */
export function forgetAccessToken() {
	cached = undefined
	minting = undefined
}

/** Fetch options that give up after FETCH_TIMEOUT_MS. */
const timed = (init: RequestInit): RequestInit => ({
	...init,
	signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
})

const base64url = (bytes: Uint8Array) =>
	btoa(String.fromCharCode(...bytes))
		.replace(/\+/g, '-')
		.replace(/\//g, '_')
		.replace(/=+$/, '')

/** An OAuth token for FCM, minted from the service-account key (an RS256 JWT) and cached until near its expiry. */
export async function accessToken(
	env: PushEnv,
	fetcher: Fetcher = fetch
): Promise<string> {
	if (cached && cached.until > Date.now() + 60_000) return cached.token
	if (!minting) {
		const p = mintAccessToken(env, fetcher).finally(() => {
			if (minting === p) minting = undefined
		})
		minting = p
	}
	return minting
}

async function mintAccessToken(env: PushEnv, fetcher: Fetcher) {
	const now = Date.now()
	const account = serviceAccount(env)
	const iat = Math.floor(now / 1000)
	const text = (value: unknown) =>
		base64url(new TextEncoder().encode(JSON.stringify(value)))
	const unsigned = `${text({ alg: 'RS256', typ: 'JWT' })}.${text({
		iss: account.client_email,
		scope: SCOPE,
		aud: TOKEN_URL,
		iat,
		exp: iat + 3600,
	})}`
	const pem = account.private_key.replace(/-----[^-]+-----|\s/g, '')
	const der = Uint8Array.from(atob(pem), (c) => c.charCodeAt(0))
	const key = await crypto.subtle.importKey(
		'pkcs8',
		der,
		{ name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' },
		false,
		['sign']
	)
	const signature = await crypto.subtle.sign(
		'RSASSA-PKCS1-v1_5',
		key,
		new TextEncoder().encode(unsigned)
	)
	const res = await fetcher(
		TOKEN_URL,
		timed({
			method: 'POST',
			headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
			body: new URLSearchParams({
				grant_type: 'urn:ietf:params:oauth:grant-type:jwt-bearer',
				assertion: `${unsigned}.${base64url(new Uint8Array(signature))}`,
			}),
		})
	)
	if (!res.ok) throw new Error(`oauth token: ${res.status}`)
	const { access_token, expires_in } = (await res.json()) as {
		access_token: string
		expires_in: number
	}
	cached = { token: access_token, until: now + expires_in * 1000 }
	return access_token
}
