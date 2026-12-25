// Pure rules for api.usewaft.app: what a request may contain and how it becomes an issue or a
// stats row. No I/O here, so `node --test` covers it without a Worker runtime.

export const KINDS = ['bug', 'idea', 'other', 'crash'] as const
export const SOURCES = ['app', 'web', 'site'] as const
export const PLATFORMS = [
	'windows',
	'macos',
	'linux',
	'android',
	'ios',
] as const
export const METHODS = ['direct', 'relay', 'localsend', 'wormhole'] as const
/** Counts newer apps add; an older app leaves them out, so they default to 0. */
export const DELIVERY = [
	'declined',
	'failed_network',
	'held',
	'held_unreachable',
	'stale',
	// Sends through the Outbox (#325): confirmed within each time, each including the ones
	// before it; the ones that weren't; and, of all those, the ones a holder took.
	'delivered_1m',
	'delivered_1h',
	'delivered_24h',
	'delivered_7d',
	'undelivered',
	'via_holder',
] as const
export const TEN_MB = 10 * 1024 * 1024

export type Kind = (typeof KINDS)[number]
export type Source = (typeof SOURCES)[number]
export type Platform = (typeof PLATFORMS)[number]

export interface Feedback {
	kind: Kind
	source: Source
	message: string
	email?: string
	diagnostics: Record<string, string>
	turnstile?: string
}

export interface Ping {
	platform: Platform
	version: string
	newWeek: boolean
	ok: number
	failed: number
	direct: number
	relay: number
	localsend: number
	wormhole: number
	bytesDirect: number
	bytesRelay: number
	delivery: Record<(typeof DELIVERY)[number], number>
}

type Result<T> = { ok: true; value: T } | { ok: false; error: string }

const isObject = (v: unknown): v is Record<string, unknown> =>
	typeof v === 'object' && v !== null && !Array.isArray(v)

const oneOf = <T extends string>(list: readonly T[], v: unknown): v is T =>
	typeof v === 'string' && (list as readonly string[]).includes(v)

export function parseFeedback(body: unknown): Result<Feedback> {
	if (!isObject(body)) return { ok: false, error: 'body' }
	const { kind, source, message, email, diagnostics, turnstile } = body
	if (!oneOf(KINDS, kind)) return { ok: false, error: 'kind' }
	if (!oneOf(SOURCES, source)) return { ok: false, error: 'source' }
	const max = kind === 'crash' ? 20_000 : 5_000
	if (typeof message !== 'string' || !message.trim() || message.length > max)
		return { ok: false, error: 'message' }
	if (
		email !== undefined &&
		email !== '' &&
		(typeof email !== 'string' ||
			email.length > 254 ||
			!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email))
	)
		return { ok: false, error: 'email' }
	const diag: Record<string, string> = {}
	if (diagnostics !== undefined) {
		if (!isObject(diagnostics)) return { ok: false, error: 'diagnostics' }
		const entries = Object.entries(diagnostics)
		if (entries.length > 20) return { ok: false, error: 'diagnostics' }
		for (const [k, v] of entries) {
			if (k.length > 40 || typeof v !== 'string' || v.length > 2_000)
				return { ok: false, error: 'diagnostics' }
			diag[k] = v
		}
	}
	return {
		ok: true,
		value: {
			kind,
			source,
			message: message.trim(),
			email: typeof email === 'string' && email ? email : undefined,
			diagnostics: diag,
			turnstile: typeof turnstile === 'string' ? turnstile : undefined,
		},
	}
}

/** How long the Worker waits for GitHub, Turnstile, Cloudflare's API and Google before giving up. */
export const FETCH_TIMEOUT_MS = 10_000
/** Feedback reports accepted per UTC day across everyone, so a flood from many networks claiming
 * `source: 'app'` (which skips Turnstile) can't bury the inbox. */
export const FEEDBACK_PER_DAY = 300
/** Queued reports waiting for the inbox workflow; past this, new ones are refused until it catches up. */
export const MAX_PENDING = 500
/** Distinct (platform, version) rows `daily` takes per day; past this, unseen versions count as `other`. */
export const VERSIONS_PER_DAY = 100

// Per device per day. Higher than any real day, low enough that one forged report moves /stats little.
const count = (v: unknown) =>
	Number.isInteger(v) && (v as number) >= 0 && (v as number) <= 10_000
const bytes = (v: unknown) =>
	Number.isInteger(v) && (v as number) >= 0 && (v as number) <= 2 ** 40 // 1 TB

/** Rounds to the nearest 10 MB; the app already does, but the server doesn't trust it. */
export const roundBytes = (n: number) => Math.round(n / TEN_MB) * TEN_MB

export function parsePing(body: unknown): Result<Ping> {
	if (!isObject(body)) return { ok: false, error: 'body' }
	const b = body
	if (!oneOf(PLATFORMS, b.platform)) return { ok: false, error: 'platform' }
	if (
		typeof b.version !== 'string' ||
		!/^\d{1,3}\.\d{1,3}\.\d{1,3}(-rc\.\d{1,3})?$/.test(b.version)
	)
		return { ok: false, error: 'version' }
	if (typeof b.new_week !== 'boolean') return { ok: false, error: 'new_week' }
	for (const k of ['ok', 'failed', ...METHODS])
		if (!count(b[k])) return { ok: false, error: k }
	for (const k of ['bytes_direct', 'bytes_relay'])
		if (!bytes(b[k])) return { ok: false, error: k }
	for (const k of DELIVERY)
		if (b[k] !== undefined && !count(b[k])) return { ok: false, error: k }
	return {
		ok: true,
		value: {
			platform: b.platform,
			version: b.version,
			newWeek: b.new_week,
			ok: b.ok as number,
			failed: b.failed as number,
			direct: b.direct as number,
			relay: b.relay as number,
			localsend: b.localsend as number,
			wormhole: b.wormhole as number,
			bytesDirect: roundBytes(b.bytes_direct as number),
			bytesRelay: roundBytes(b.bytes_relay as number),
			delivery: Object.fromEntries(
				DELIVERY.map((k) => [k, (b[k] as number | undefined) ?? 0])
			) as Ping['delivery'],
		},
	}
}

const LABEL: Record<Kind, string> = {
	bug: 'Something is broken',
	idea: 'Idea',
	other: 'Other',
	crash: 'Crash report',
}

// User text goes inside a ~~~ fence so it can't @mention people or inject markdown,
// and loses any `<!--` so a reply marker copied from a public issue never matches.
const fence = (text: string) =>
	`~~~text\n${text.replaceAll('~~~', '~ ~ ~').replaceAll('<!--', '<! --')}\n~~~`

/** The marker the done-email webhook looks for; it survives a transfer to the public repo.
 * Only `issueFor` writes one: `fence` breaks any the sender's text holds. */
export const replyMarker = (token: string) => `<!-- waft-reply:${token} -->`
export const findReplyToken = (body: string | null | undefined) =>
	[...(body ?? '').matchAll(/<!-- waft-reply:([0-9a-f-]{36}) -->/g)].at(-1)?.[1]

const MAX_BODY = 60_000

export function issueFor(f: Feedback, replyToken?: string) {
	const firstLine = f.message.split('\n')[0].slice(0, 70)
	const diag = Object.entries(f.diagnostics)
		.map(([k, v]) => `${k}: ${v}`)
		.join('\n')
	let text = [
		`**${LABEL[f.kind]}**, sent from the ${f.source === 'app' ? 'app' : f.source === 'web' ? 'web app' : 'website'}.`,
		fence(f.message),
		diag ? `**Diagnostics**\n${fence(diag)}` : '',
	]
		.filter(Boolean)
		.join('\n\n')
	// GitHub refuses bodies over 65,536 characters, and fencing can grow the text by 5/3.
	if (text.length > MAX_BODY)
		text = `${text.slice(0, MAX_BODY)}\n~~~\n\n(Cut to fit GitHub's limit.)`
	const body = replyToken
		? `${text}\n\nThe sender asked for a reply when this is done.\n${replyMarker(replyToken)}`
		: text
	return {
		title: `[${f.kind}] ${firstLine}`,
		body,
		labels: [f.kind, `from-${f.source}`],
	}
}

export type Column = 'heard' | 'planned' | 'building' | 'done' | 'notDoing'

export interface GitHubIssue {
	number: number
	title: string
	state?: string
	labels: { name: string }[]
	pull_request?: unknown
	/** 👍 reactions on the issue. */
	votes?: number
}

export interface Card {
	number: number
	title: string
	url: string
	votes: number
	reason?: string
}

/** "feat(ios): iOS build" and "[idea] dark mode" read as "iOS build" and "Dark mode" on the board. */
export function plainTitle(title: string) {
	const t = title
		.replace(/^\[\w+\]\s*/, '')
		.replace(
			/^(feat|fix|chore|docs|refactor|perf|build|ci|test|release|security)(\([^)]*\))?!?:\s*/i,
			''
		)
	// "iOS" and "macOS" keep their case.
	return /^[a-z][A-Z]/.test(t) ? t : t.charAt(0).toUpperCase() + t.slice(1)
}

/** One card per issue, in its furthest column when it carries several board labels. A closed
 * issue still labelled heard, planned or building (a duplicate, say) is left off. Links are built
 * here, not taken from the snapshot, so they can only point at the repo's issues. Open columns
 * are sorted by votes (👍 on the issue), most first; ties and Done keep the snapshot's order. */
export function boardFrom(issues: GitHubIssue[], repo: string) {
	const rank: Column[] = ['notDoing', 'heard', 'planned', 'building', 'done']
	const board: Record<Column, Card[]> = {
		heard: [],
		planned: [],
		building: [],
		done: [],
		notDoing: [],
	}
	const seen = new Set<number>()
	for (const issue of issues) {
		if (issue.pull_request || seen.has(issue.number)) continue
		const names = issue.labels.map((l) =>
			l.name === 'not-doing' ? 'notDoing' : l.name
		)
		const column = [...rank].reverse().find((c) => names.includes(c))
		if (!column) continue
		if (issue.state === 'closed' && column !== 'done' && column !== 'notDoing')
			continue
		seen.add(issue.number)
		board[column].push({
			number: issue.number,
			title: plainTitle(issue.title),
			url: `https://github.com/${repo}/issues/${issue.number}`,
			votes: Number.isSafeInteger(issue.votes)
				? Math.max(0, issue.votes ?? 0)
				: 0,
		})
	}
	for (const column of ['heard', 'planned', 'building'] as const)
		board[column].sort((a, b) => b.votes - a.votes)
	return board
}

/** UTC day as YYYY-MM-DD. */
export const dayOf = (d: Date) => d.toISOString().slice(0, 10)

/** The Monday-to-Sunday UTC week before the one containing `d`. */
export function lastFullWeek(d: Date): { from: string; to: string } {
	const dow = (d.getUTCDay() + 6) % 7 // Monday = 0
	const monday = new Date(
		Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate() - dow)
	)
	const prevMonday = new Date(monday.getTime() - 7 * 86_400_000)
	const prevSunday = new Date(monday.getTime() - 86_400_000)
	return { from: dayOf(prevMonday), to: dayOf(prevSunday) }
}

/** Installer downloads across releases; signatures and updater manifests aren't downloads. */
export function countDownloads(
	releases: { assets: { name: string; download_count: number }[] }[]
) {
	return releases
		.flatMap((r) => r.assets)
		.filter((a) => !/\.(sig|json|txt)$/i.test(a.name))
		.reduce((sum, a) => sum + a.download_count, 0)
}

/** Compares two strings in time that depends on neither where they differ nor their lengths:
 * it compares their SHA-256 digests, which are always 32 bytes. */
export async function sameText(a: string, b: string) {
	const digest = async (text: string) =>
		new Uint8Array(
			await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
		)
	const [x, y] = await Promise.all([digest(a), digest(b)])
	let diff = 0
	for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i]
	return diff === 0
}

/** A `Bearer <secret>` header; never true when the secret isn't set. */
export const authorized = async (
	header: string | null,
	secret: string | undefined
) => !!secret && !!header && (await sameText(header, `Bearer ${secret}`))

export async function verifySignature(
	secret: string,
	payload: string,
	header: string | null
) {
	if (!header?.startsWith('sha256=')) return false
	const key = await crypto.subtle.importKey(
		'raw',
		new TextEncoder().encode(secret),
		{ name: 'HMAC', hash: 'SHA-256' },
		false,
		['sign']
	)
	const mac = new Uint8Array(
		await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(payload))
	)
	const expected = `sha256=${[...mac].map((b) => b.toString(16).padStart(2, '0')).join('')}`
	return await sameText(expected, header)
}

/** Every day from `from` to `to`, with zeros where nothing was counted, so charts don't skip days. */
export function fillDays<T extends { day: string }>(
	rows: readonly T[],
	from: string,
	to: string,
	empty: Omit<T, 'day'>
): T[] {
	const byDay = new Map(rows.map((r) => [r.day, r]))
	const out: T[] = []
	for (
		let d = new Date(`${from}T00:00:00Z`);
		dayOf(d) <= to;
		d = new Date(d.getTime() + 86_400_000)
	)
		out.push(byDay.get(dayOf(d)) ?? ({ ...empty, day: dayOf(d) } as T))
	return out
}

/** Installer downloads per release, oldest first; releases sent before versions were included are left out. */
export function downloadsByRelease(
	releases: {
		version?: string
		published?: string | null
		assets: { name: string; download_count: number }[]
	}[]
) {
	return releases
		.filter((r) => r.version && r.published)
		.map((r) => ({
			version: r.version as string,
			published: r.published as string,
			downloads: countDownloads([r]),
		}))
		.sort((a, b) => a.published.localeCompare(b.published))
}

/** Reads a body of at most `limit` bytes as text, reading no further than that: a chunked body
 * has no Content-Length. `null` when it's too big; `''` when there is none. */
export async function readText(
	request: Request,
	limit: number
): Promise<string | null> {
	if (Number(request.headers.get('content-length')) > limit) return null
	const reader = request.body?.getReader()
	if (!reader) return ''
	const chunks: Uint8Array[] = []
	let size = 0
	for (;;) {
		const { done, value } = await reader.read()
		if (done) break
		size += value.byteLength
		if (size > limit) {
			await reader.cancel()
			return null
		}
		chunks.push(value)
	}
	return new Blob(chunks).text()
}

/** Parses a JSON body of at most `limit` bytes; `undefined` when it's too big or not JSON. */
export async function readJson(
	request: Request,
	limit: number
): Promise<unknown> {
	const text = await readText(request, limit)
	if (!text) return undefined
	try {
		return JSON.parse(text)
	} catch {
		return undefined
	}
}
