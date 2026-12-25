// api.usewaft.app: feedback and crash reports become issues in the private inbox repo, the
// app's anonymous daily count becomes per-day totals, and /stats serves the public numbers.
// No IP address is stored anywhere; the rate limiter keys on it in memory only.
import {
	authorized,
	boardFrom,
	countDownloads,
	dayOf,
	downloadsByRelease,
	FEEDBACK_PER_DAY,
	FETCH_TIMEOUT_MS,
	type Feedback,
	fillDays,
	findReplyToken,
	type GitHubIssue,
	issueFor,
	lastFullWeek,
	MAX_PENDING,
	parseFeedback,
	parsePing,
	readJson,
	readText,
	VERSIONS_PER_DAY,
	verifySignature,
} from './logic.ts'
import { register, STALE_MS, unregister, wake } from './push.ts'

export interface Env {
	DB: D1Database
	EMAIL: SendEmail
	FEEDBACK_LIMIT: RateLimit
	PING_LIMIT: RateLimit
	PUSH_LIMIT: RateLimit
	INBOX_REPO: string
	/** Accounts that file inbox issues, comma-separated: GITHUB_TOKEN's owner, and the inbox
	 * repo's workflow (github-actions[bot]) while the Worker has no token. */
	INBOX_AUTHOR: string
	PUBLIC_REPO: string
	PLAY_INSTALLS: string
	WEB_ANALYTICS_SITE_TAG: string
	ACCOUNT_ID: string
	GITHUB_TOKEN?: string
	/** Shared with the inbox repo's workflow that files queued reports. */
	INBOX_SECRET?: string
	/** Shared with the public repo's `board` workflow that sends issues and numbers. */
	SYNC_SECRET?: string
	WEBHOOK_SECRET: string
	TURNSTILE_SECRET: string
	CF_ANALYTICS_TOKEN?: string
	/** The FCM sender's service-account key (JSON), for push wake-up (ADR 0016). */
	FCM_SERVICE_ACCOUNT: string
}

const CORS = {
	'Access-Control-Allow-Origin': '*',
	'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
	'Access-Control-Allow-Headers': 'Content-Type',
}

const json = (
	data: unknown,
	status = 200,
	extra: Record<string, string> = {}
) =>
	new Response(JSON.stringify(data), {
		status,
		headers: { 'Content-Type': 'application/json', ...CORS, ...extra },
	})

/** GitHub's issue webhook payloads are well under this; anything bigger isn't one. */
export const MAX_WEBHOOK_BYTES = 1_000_000

const github = (env: Env, path: string, init: RequestInit = {}) =>
	fetch(`https://api.github.com${path}`, {
		...init,
		signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
		headers: {
			Accept: 'application/vnd.github+json',
			'User-Agent': 'waft-api',
			'X-GitHub-Api-Version': '2022-11-28',
			...(env.GITHUB_TOKEN
				? { Authorization: `Bearer ${env.GITHUB_TOKEN}` }
				: {}),
			...init.headers,
		},
	})

async function turnstileOk(env: Env, token: string | undefined, ip: string) {
	if (!token) return false
	const form = new FormData()
	form.append('secret', env.TURNSTILE_SECRET)
	form.append('response', token)
	form.append('remoteip', ip)
	const res = await fetch(
		'https://challenges.cloudflare.com/turnstile/v0/siteverify',
		{
			method: 'POST',
			body: form,
			signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
		}
	)
	return ((await res.json()) as { success?: boolean }).success === true
}

/** Takes one of `day`'s FEEDBACK_PER_DAY slots; false once they're gone. */
async function claimFeedbackSlot(env: Env, day: string) {
	const row = await env.DB.prepare(
		`INSERT INTO feedback_daily (day, n) VALUES (?1, 1)
		 ON CONFLICT (day) DO UPDATE SET n = n + 1 WHERE n < ?2
		 RETURNING n`
	)
		.bind(day, FEEDBACK_PER_DAY)
		.first()
	return row !== null
}

/** Gives a slot back: its report wasn't filed, so the sender can try again. */
async function releaseFeedbackSlot(env: Env, day: string) {
	await env.DB.prepare('UPDATE feedback_daily SET n = n - 1 WHERE day = ?')
		.bind(day)
		.run()
		.catch((e) => console.error('feedback slot not given back', e))
}

async function feedback(request: Request, env: Env) {
	const ip = request.headers.get('cf-connecting-ip') ?? 'unknown'
	if (!(await env.FEEDBACK_LIMIT.limit({ key: ip })).success)
		return json({ error: 'slow_down' }, 429)
	const parsed = parseFeedback(await readJson(request, 64_000))
	if (!parsed.ok) return json({ error: parsed.error }, 400)
	const f = parsed.value
	// The website and the web app prove they're a person; the app is covered by the rate limit
	// per network and, since anyone can claim source 'app', by the global daily cap below.
	if (f.source !== 'app') {
		const human = await turnstileOk(env, f.turnstile, ip).catch((e) => {
			console.error('turnstile failed', e instanceof Error ? e.message : e)
			return null
		})
		if (human === null) return json({ error: 'unavailable' }, 502)
		if (!human) return json({ error: 'turnstile' }, 403)
	}
	// Without a token of its own, the Worker queues the issue for the inbox repo's workflow;
	// a queue the workflow isn't draining takes no more.
	if (!env.GITHUB_TOKEN) {
		const queued = await env.DB.prepare(
			'SELECT COUNT(*) AS n FROM pending'
		).first<{ n: number }>()
		if ((queued?.n ?? 0) >= MAX_PENDING)
			return json({ error: 'slow_down' }, 429)
	}
	const day = dayOf(new Date())
	if (!(await claimFeedbackSlot(env, day)))
		return json({ error: 'slow_down' }, 429)
	let filed = false
	try {
		filed = await fileFeedback(env, f)
	} finally {
		if (!filed) await releaseFeedbackSlot(env, day)
	}
	return filed ? json({ ok: true }) : json({ error: 'unavailable' }, 502)
}

/** Files a report as an issue, or queues it; false when GitHub didn't take it. */
async function fileFeedback(env: Env, f: Feedback): Promise<boolean> {
	const token = f.email ? crypto.randomUUID() : undefined
	const issue = issueFor(f, token)
	const saveReply = token
		? env.DB.prepare(
				'INSERT INTO replies (token, email, created) VALUES (?, ?, ?)'
			).bind(token, f.email, Date.now())
		: undefined
	if (!env.GITHUB_TOKEN) {
		// One transaction: a queued issue never promises a reply whose address wasn't saved,
		// and an address is never kept for an issue that wasn't queued.
		await env.DB.batch([
			...(saveReply ? [saveReply] : []),
			env.DB.prepare('INSERT INTO pending (issue, created) VALUES (?, ?)').bind(
				JSON.stringify(issue),
				Date.now()
			),
		])
		return true
	}
	// The address is saved before the issue promises a reply, and removed if the issue fails.
	if (saveReply) await saveReply.run()
	const res = await github(env, `/repos/${env.INBOX_REPO}/issues`, {
		method: 'POST',
		body: JSON.stringify(issue),
	}).catch((e) => {
		console.error('issue create failed', e)
		return null
	})
	if (!res?.ok) {
		if (res) console.error('issue create failed', res.status, await res.text())
		if (token)
			await env.DB.prepare('DELETE FROM replies WHERE token = ?')
				.bind(token)
				.run()
		return false
	}
	return true
}

// shortcut: counts carry no ID, so a script on many networks can still inflate /stats past the
// per-network limit, within parsePing's per-report ceilings; add a signed app token if the
// numbers ever look off.
async function ping(request: Request, env: Env) {
	const ip = request.headers.get('cf-connecting-ip') ?? 'unknown'
	if (!(await env.PING_LIMIT.limit({ key: ip })).success)
		return json({ error: 'slow_down' }, 429)
	const parsed = parsePing(await readJson(request, 2_000))
	if (!parsed.ok) return json({ error: parsed.error }, 400)
	const p = parsed.value
	const d = p.delivery
	const day = dayOf(new Date())
	// Any well-formed version is taken, but only VERSIONS_PER_DAY of them a day, so made-up
	// versions can't grow `daily` without end; past that, a version not yet seen today counts
	// as `other`. Two pings racing past the cap can add a row or two; the bound still holds.
	const seen = await env.DB.prepare(
		`SELECT EXISTS (SELECT 1 FROM daily WHERE day = ?1 AND platform = ?2 AND version = ?3) AS known,
		        (SELECT COUNT(*) FROM daily WHERE day = ?1) AS n`
	)
		.bind(day, p.platform, p.version)
		.first<{ known: number; n: number }>()
	const version =
		seen?.known || (seen?.n ?? 0) < VERSIONS_PER_DAY ? p.version : 'other'
	await env.DB.prepare(
		`INSERT INTO daily (day, platform, version, devices, new_week, ok, failed, direct, relay, localsend, wormhole, bytes_direct, bytes_relay,
		                    declined, failed_network, held, held_unreachable, stale,
		                    delivered_1m, delivered_1h, delivered_24h, delivered_7d, undelivered, via_holder)
		 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
		         ?18, ?19, ?20, ?21, ?22, ?23)
		 ON CONFLICT (day, platform, version) DO UPDATE SET
		   devices = devices + 1, new_week = new_week + ?4, ok = ok + ?5, failed = failed + ?6,
		   direct = direct + ?7, relay = relay + ?8, localsend = localsend + ?9, wormhole = wormhole + ?10,
		   bytes_direct = bytes_direct + ?11, bytes_relay = bytes_relay + ?12,
		   declined = declined + ?13, failed_network = failed_network + ?14, held = held + ?15,
		   held_unreachable = held_unreachable + ?16, stale = stale + ?17,
		   delivered_1m = delivered_1m + ?18, delivered_1h = delivered_1h + ?19,
		   delivered_24h = delivered_24h + ?20, delivered_7d = delivered_7d + ?21,
		   undelivered = undelivered + ?22, via_holder = via_holder + ?23`
	)
		.bind(
			day,
			p.platform,
			version,
			p.newWeek ? 1 : 0,
			p.ok,
			p.failed,
			p.direct,
			p.relay,
			p.localsend,
			p.wormhole,
			p.bytesDirect,
			p.bytesRelay,
			d.declined,
			d.failed_network,
			d.held,
			d.held_unreachable,
			d.stale,
			d.delivered_1m,
			d.delivered_1h,
			d.delivered_24h,
			d.delivered_7d,
			d.undelivered,
			d.via_holder
		)
		.run()
	return json({ ok: true })
}

async function websiteVisitors(env: Env, from: string, to: string) {
	if (!env.CF_ANALYTICS_TOKEN || !env.WEB_ANALYTICS_SITE_TAG) return null
	const query = `query($account: String!, $tag: String!, $from: Date!, $to: Date!) {
		viewer { accounts(filter: { accountTag: $account }) {
			rumPageloadEventsAdaptiveGroups(limit: 100, filter: { siteTag: $tag, date_geq: $from, date_leq: $to }, orderBy: [date_ASC]) { dimensions { date } sum { visits } }
		} } }`
	const res = await fetch('https://api.cloudflare.com/client/v4/graphql', {
		method: 'POST',
		signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
		headers: {
			Authorization: `Bearer ${env.CF_ANALYTICS_TOKEN}`,
			'Content-Type': 'application/json',
		},
		body: JSON.stringify({
			query,
			variables: {
				account: env.ACCOUNT_ID,
				tag: env.WEB_ANALYTICS_SITE_TAG,
				from,
				to,
			},
		}),
	})
	if (!res.ok) {
		console.error('web analytics failed', res.status, await res.text())
		return null
	}
	const data = (await res.json()) as {
		data?: {
			viewer?: {
				accounts?: {
					rumPageloadEventsAdaptiveGroups?: {
						dimensions: { date: string }
						sum: { visits: number }
					}[]
				}[]
			}
		}
	}
	const days = (
		data.data?.viewer?.accounts?.[0]?.rumPageloadEventsAdaptiveGroups ?? []
	).map((g) => ({ day: g.dimensions.date, visits: g.sum.visits }))
	return fillDays(days, from, to, { visits: 0 })
}

async function computeStats(env: Env) {
	const now = new Date()
	const yesterday = dayOf(new Date(now.getTime() - 86_400_000))
	const week = lastFullWeek(now)
	const sevenDaysAgo = dayOf(new Date(now.getTime() - 7 * 86_400_000))
	// The charts on /stats show the last 30 full days.
	const monthAgo = dayOf(new Date(now.getTime() - 30 * 86_400_000))

	const [daily, weekly, recent, total, perDay] = await env.DB.batch([
		env.DB.prepare(
			'SELECT platform, SUM(devices) AS n FROM daily WHERE day = ? GROUP BY platform'
		).bind(yesterday),
		env.DB.prepare(
			'SELECT platform, SUM(new_week) AS n FROM daily WHERE day BETWEEN ? AND ? GROUP BY platform'
		).bind(week.from, week.to),
		env.DB.prepare(
			`SELECT SUM(ok) AS ok, SUM(failed) AS failed, SUM(direct) AS direct, SUM(relay) AS relay,
			        TOTAL(bytes_direct) AS bd, TOTAL(bytes_relay) AS br,
			        SUM(declined) AS declined, SUM(failed_network) AS failed_network, SUM(held) AS held,
			        SUM(held_unreachable) AS held_unreachable, SUM(stale) AS stale,
			        SUM(delivered_1m) AS delivered_1m, SUM(delivered_1h) AS delivered_1h,
			        SUM(delivered_24h) AS delivered_24h, SUM(delivered_7d) AS delivered_7d,
			        SUM(undelivered) AS undelivered, SUM(via_holder) AS via_holder
			 FROM daily WHERE day BETWEEN ? AND ?`
		).bind(sevenDaysAgo, yesterday),
		env.DB.prepare(
			'SELECT SUM(ok) AS ok, TOTAL(bytes_direct) + TOTAL(bytes_relay) AS bytes FROM daily'
		),
		env.DB.prepare(
			`SELECT day, SUM(devices) AS users, SUM(ok) AS transfers,
			        TOTAL(bytes_direct) + TOTAL(bytes_relay) AS bytes
			 FROM daily WHERE day BETWEEN ? AND ? GROUP BY day`
		).bind(monthAgo, yesterday),
	])
	const byPlatform = (rows: unknown[]) =>
		Object.fromEntries(
			(rows as { platform: string; n: number }[]).map((r) => [r.platform, r.n])
		)
	const r = (recent.results[0] ?? {}) as Record<string, number | null>
	const t = (total.results[0] ?? {}) as Record<string, number | null>
	const share = (part: number | null, whole: number) =>
		whole ? (part ?? 0) / whole : null
	const viaIroh = (r.direct ?? 0) + (r.relay ?? 0)
	const bytesWeek = (r.bd ?? 0) + (r.br ?? 0)
	const queued = (r.delivered_7d ?? 0) + (r.undelivered ?? 0)

	const [snapshot, visitors] = await Promise.all([
		githubSnapshot(env),
		websiteVisitors(env, monthAgo, yesterday).catch((e) => {
			console.error('web analytics failed', e)
			return null
		}),
	])

	return {
		updated: now.toISOString(),
		users: {
			daily: byPlatform(daily.results),
			weekly: byPlatform(weekly.results),
			week,
		},
		transfers: {
			week: r.ok ?? 0,
			failedWeek: r.failed ?? 0,
			total: t.ok ?? 0,
		},
		// Why sends didn't go straight through, last 7 days. `declined` and `failedNetwork`
		// are part of `failedWeek`; `held` sends are part of `week`.
		delivery: {
			declined: r.declined ?? 0,
			failedNetwork: r.failed_network ?? 0,
			held: r.held ?? 0,
			heldUnreachable: r.held_unreachable ?? 0,
			stale: r.stale ?? 0,
		},
		// Sends through the Outbox that were settled in the last 7 days, and the share of them
		// confirmed within each time (#325). A lost or wiped phone never reports, so it reads high.
		arrival: {
			sends: queued,
			viaHolder: r.via_holder ?? 0,
			within: {
				minute: share(r.delivered_1m, queued),
				hour: share(r.delivered_1h, queued),
				day: share(r.delivered_24h, queued),
				week: share(r.delivered_7d, queued),
			},
		},
		bytes: { week: bytesWeek, total: t.bytes ?? 0 },
		relayShare: {
			transfers: share(r.relay, viaIroh),
			bytes: share(r.br, bytesWeek),
		},
		downloads: {
			github: snapshot ? countDownloads(snapshot.releases) : null,
			// Hand-maintained until Play's install reports are wired up (docs/feedback.md).
			play: Number(env.PLAY_INSTALLS) || null,
		},
		websiteVisitorsWeek: visitors
			? visitors
					.filter((d) => d.day >= sevenDaysAgo)
					.reduce((sum, d) => sum + d.visits, 0)
			: null,
		stars: snapshot?.stars ?? null,
		history: {
			days: fillDays(
				perDay.results as {
					day: string
					users: number
					transfers: number
					bytes: number
				}[],
				monthAgo,
				yesterday,
				{ users: 0, transfers: 0, bytes: 0 }
			),
			visitors,
			releases: snapshot ? downloadsByRelease(snapshot.releases) : null,
		},
	}
}

async function stats(request: Request, env: Env, ctx: ExecutionContext) {
	const cache = caches.default
	const key = new Request(new URL('/stats?v=3', request.url).toString())
	const hit = await cache.match(key)
	if (hit) return hit
	const res = json(await computeStats(env), 200, {
		'Cache-Control': 'public, max-age=3600',
	})
	ctx.waitUntil(cache.put(key, res.clone()))
	return res
}

/** The inbox repo's workflow takes queued issues (GET) and confirms the ones it filed (POST). */
async function inbox(request: Request, env: Env) {
	if (
		!(await authorized(request.headers.get('authorization'), env.INBOX_SECRET))
	)
		return json({ error: 'unauthorized' }, 401)
	if (request.method === 'GET') {
		const { results } = await env.DB.prepare(
			'SELECT id, issue FROM pending ORDER BY id LIMIT 50'
		).all<{ id: number; issue: string }>()
		return json(results.map((r) => ({ id: r.id, ...JSON.parse(r.issue) })))
	}
	if (request.method !== 'POST') return json({ error: 'not_found' }, 404)
	const body = (await readJson(request, 10_000)) as
		| { ids?: unknown }
		| undefined
	// D1 binds at most 100 parameters per query.
	const ids = Array.isArray(body?.ids)
		? body.ids.filter(Number.isInteger).slice(0, 100)
		: []
	if (ids.length)
		await env.DB.prepare(
			`DELETE FROM pending WHERE id IN (${ids.map(() => '?').join(',')})`
		)
			.bind(...ids)
			.run()
	return json({ ok: true })
}

/** What the public repo's `board` workflow last sent: issues with board labels, stars and
 * release downloads. Cloudflare's shared addresses are rate-limited by GitHub's API, so the
 * Worker doesn't read GitHub itself. */
interface GitHubSnapshot {
	issues: (GitHubIssue & { reason?: string })[]
	stars: number
	releases: {
		version?: string
		published?: string | null
		prerelease?: boolean
		body?: string | null
		assets: { name: string; download_count: number }[]
	}[]
}

async function githubSnapshot(env: Env) {
	const row = await env.DB.prepare(
		"SELECT value FROM snapshot WHERE key = 'github'"
	).first<{
		value: string
	}>()
	return row ? (JSON.parse(row.value) as GitHubSnapshot) : null
}

async function saveSnapshot(request: Request, env: Env) {
	if (
		!(await authorized(request.headers.get('authorization'), env.SYNC_SECRET))
	)
		return json({ error: 'unauthorized' }, 401)
	const body = (await readJson(request, 2_000_000)) as
		| Partial<GitHubSnapshot>
		| undefined
	if (
		!Array.isArray(body?.issues) ||
		!Array.isArray(body.releases) ||
		typeof body.stars !== 'number'
	)
		return json({ error: 'body' }, 400)
	await env.DB.prepare(
		"INSERT INTO snapshot (key, value, updated) VALUES ('github', ?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?1, updated = ?2"
	)
		.bind(JSON.stringify(body), Date.now())
		.run()
	return json({ ok: true })
}

/** Release notes for the app's What's new sheet, shaped like GitHub's release list. Phones
 * often share an address with many others, and GitHub then refuses them (60 requests an hour
 * for each address). */
async function releases(request: Request, env: Env, ctx: ExecutionContext) {
	const cache = caches.default
	const key = new Request(new URL('/releases', request.url).toString())
	const hit = await cache.match(key)
	if (hit) return hit
	const snapshot = await githubSnapshot(env)
	const list = (snapshot?.releases ?? [])
		.filter((r) => r.version && r.published && r.body)
		.map((r) => ({
			tag_name: `v${r.version}`,
			prerelease: r.prerelease ?? false,
			draft: false,
			published_at: r.published,
			body: r.body,
		}))
	const res = json(list, 200, { 'Cache-Control': 'public, max-age=60' })
	ctx.waitUntil(cache.put(key, res.clone()))
	return res
}

async function computeIdeas(env: Env) {
	const snapshot = await githubSnapshot(env)
	const board = boardFrom(snapshot?.issues ?? [], env.PUBLIC_REPO)
	const reasons = new Map(snapshot?.issues.map((i) => [i.number, i.reason]))
	for (const card of board.notDoing)
		card.reason = reasons.get(card.number)?.slice(0, 200)
	return board
}

async function ideas(request: Request, env: Env, ctx: ExecutionContext) {
	const cache = caches.default
	const key = new Request(new URL('/ideas', request.url).toString())
	const hit = await cache.match(key)
	if (hit) return hit
	const res = json(await computeIdeas(env), 200, {
		'Cache-Control': 'public, max-age=60',
	})
	ctx.waitUntil(cache.put(key, res.clone()))
	return res
}

async function webhook(request: Request, env: Env) {
	const payload = await readText(request, MAX_WEBHOOK_BYTES)
	if (payload === null) return new Response('too big', { status: 413 })
	if (
		!(await verifySignature(
			env.WEBHOOK_SECRET,
			payload,
			request.headers.get('x-hub-signature-256')
		))
	)
		return new Response('bad signature', { status: 401 })
	if (request.headers.get('x-github-event') !== 'issues')
		return new Response('ignored')
	let event: {
		action?: unknown
		issue?: {
			title?: unknown
			body?: unknown
			state_reason?: unknown
			user?: { login?: unknown }
		}
	}
	try {
		event = JSON.parse(payload)
	} catch {
		return new Response('bad json', { status: 400 })
	}
	const issue = event?.issue
	if (typeof issue?.title !== 'string')
		return new Response('bad json', { status: 400 })
	if (event.action !== 'closed' || issue.state_reason !== 'completed')
		return new Response('ignored')
	// Only issues the Worker filed carry a real marker; anyone can open a public issue with a copied one.
	const login = issue.user?.login
	if (typeof login !== 'string' || !env.INBOX_AUTHOR.split(',').includes(login))
		return new Response('not ours')
	const token = findReplyToken(
		typeof issue.body === 'string' ? issue.body : null
	)
	if (!token) return new Response('no reply wanted')
	// Taking the address and deleting it is one statement, so a retried or duplicate delivery
	// finds nothing and never emails twice.
	const row = await env.DB.prepare(
		'DELETE FROM replies WHERE token = ? RETURNING email, created'
	)
		.bind(token)
		.first<{ email: string; created: number }>()
	if (!row) return new Response('already sent')
	const what = issue.title.replace(/^\[\w+\]\s*/, '')
	try {
		await env.EMAIL.send({
			from: { email: 'feedback@usewaft.app', name: 'Waft' },
			to: row.email,
			subject: 'Done: what you sent us is in Waft',
			text: `Hi,\n\nYou wrote to us about: "${what}"\n\nThat's now done, and it's in the latest version of Waft (or the next one, coming soon). See what's changed: https://usewaft.app/whats-new\n\nThanks for taking the time to tell us. We've now deleted your email address.\n\nWaft`,
		})
	} catch (e) {
		// Nothing went out: put the address back so GitHub's redelivery can try again.
		console.error('reply email failed', e instanceof Error ? e.message : e)
		await env.DB.prepare(
			'INSERT OR IGNORE INTO replies (token, email, created) VALUES (?, ?, ?)'
		)
			.bind(token, row.email, row.created)
			.run()
		return new Response('email failed', { status: 502 })
	}
	return new Response('sent')
}

/** Uptime check: the Worker answers and D1 takes a query. Says nothing else. */
async function health(env: Env) {
	const headers = { 'Cache-Control': 'no-store' }
	try {
		await env.DB.prepare('SELECT 1').first()
		return json({ ok: true }, 200, headers)
	} catch (e) {
		console.error('health: d1 failed', e instanceof Error ? e.message : e)
		return json({ ok: false }, 503, headers)
	}
}

const PUSH: Record<
	string,
	(body: unknown, env: Env) => Promise<{ status: number; body: unknown }>
> = {
	'/push/register': register,
	'/push/unregister': unregister,
	'/push/wake': (body, env) => wake(body, env),
}

export default {
	async fetch(request, env, ctx) {
		const { pathname } = new URL(request.url)
		if (request.method === 'OPTIONS')
			return new Response(null, { headers: CORS })
		if (request.method === 'POST' && pathname === '/feedback')
			return feedback(request, env)
		if (request.method === 'POST' && pathname === '/ping')
			return ping(request, env)
		if (request.method === 'POST' && Object.hasOwn(PUSH, pathname)) {
			// Each register saves a row for 270 days and each wake costs queries, so cap them per IP.
			// Wakes count apart, so heavy waking behind one NAT can't stop its phones registering.
			const ip = request.headers.get('cf-connecting-ip') ?? 'unknown'
			const bucket = pathname === '/push/wake' ? 'wake' : 'register'
			if (!(await env.PUSH_LIMIT.limit({ key: `${bucket}:${ip}` })).success)
				return json({ error: 'slow_down' }, 429)
			const { status, body } = await PUSH[pathname](
				await readJson(request, 8_000),
				env
			)
			return json(body, status)
		}
		if (request.method === 'GET' && pathname === '/ideas')
			return ideas(request, env, ctx)
		if (pathname === '/inbox') return inbox(request, env)
		if (request.method === 'POST' && pathname === '/github-data')
			return saveSnapshot(request, env)
		if (request.method === 'GET' && pathname === '/releases')
			return releases(request, env, ctx)
		if (request.method === 'GET' && pathname === '/stats')
			return stats(request, env, ctx)
		if (request.method === 'POST' && pathname === '/github')
			return webhook(request, env)
		if (request.method === 'GET' && pathname === '/health') return health(env)
		return json({ error: 'not_found' }, 404)
	},
	// Reply addresses nobody closed an issue for are deleted after a year (privacy policy).
	async scheduled(_event, env) {
		await env.DB.prepare('DELETE FROM replies WHERE created < ?')
			.bind(Date.now() - 365 * 86_400_000)
			.run()
		// Push IDs no phone refreshed for 270 days (ADR 0016).
		await env.DB.prepare('DELETE FROM push WHERE updated < ?')
			.bind(Date.now() - STALE_MS)
			.run()
		// The daily feedback cap reads only today's count; keep a week for a look back.
		await env.DB.prepare('DELETE FROM feedback_daily WHERE day < ?')
			.bind(dayOf(new Date(Date.now() - 7 * 86_400_000)))
			.run()
	},
} satisfies ExportedHandler<Env>
