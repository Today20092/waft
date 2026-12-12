import type { Delivery, RecipientResult } from '@/core/bindings'
import { t } from '.'

/** How one recipient's delivery stands, as its own row says it. */
export function deliveryText(result: RecipientResult) {
	return result.items ? outcomeText([result]) : t(`outcome.${result.delivery}`)
}

/**
 * How a send stands, the headline first: `['2 of 3 delivered', '1 declined']`.
 * `outcome_parts` in `src-tauri/src/notification_text.rs` does the same for
 * notifications; `outcomes.cases.json` tests both.
 */
export function outcomeParts(results: RecipientResult[]): string[] {
	const items = results.length === 1 ? results[0].items : null
	if (items)
		return [
			t('outcome.count.delivered', {
				count: items.delivered,
				total: items.total,
			}),
			...(['skipped', 'failed', 'unconfirmed'] as const)
				.filter((key) => items[key] > 0)
				.map((key) => t(`outcome.count.${key}`, { count: items[key] })),
		]
	const count = (delivery: Delivery) =>
		results.filter((r) => r.delivery === delivery).length
	if (count('pending') > 0) return [t('outcome.pending')]
	const kinds = ORDER.filter((delivery) => count(delivery) > 0)
	if (kinds.length === 1)
		return [
			kinds[0] === 'delivered' ? t('outcome.sent') : t(`outcome.${kinds[0]}`),
		]
	return [
		t('outcome.count.delivered', {
			count: count('delivered'),
			total: results.length,
		}),
		...kinds
			.filter((delivery) => delivery !== 'delivered')
			.map((d) => t(`outcome.count.${d}`, { count: count(d) })),
	]
}

/** The colour of a send's summary: green only when everyone has it,
 * red only when something is known to have failed. */
export function outcomeTone(results: RecipientResult[]) {
	const all = (kinds: Delivery[]) =>
		results.every((r) => kinds.includes(r.delivery))
	if (all(ARRIVED)) return 'success'
	if (all([...ARRIVED, ...CALM])) return 'muted'
	return all([...ARRIVED, ...CALM, 'unconfirmed']) ? 'warning' : 'error'
}

const ARRIVED: Delivery[] = [
	'delivered',
	'received',
	'holderSays',
	'served',
	'alreadyHere',
]
/** Nothing went wrong: it is on its way, or someone chose this. */
const CALM: Delivery[] = [
	'pending',
	'queued',
	'held',
	'declined',
	'expired',
	'cancelled',
]

/** `outcomeParts` as one line. */
export const outcomeText = (results: RecipientResult[]) =>
	outcomeParts(results).join(' · ')

/** The order a summary lists them in: the core's. `pending` never gets here. */
const ORDER = [
	'delivered',
	'partial',
	'received',
	'holderSays',
	'served',
	'alreadyHere',
	'queued',
	'held',
	'unconfirmed',
	'declined',
	'failed',
	'expired',
	'removed',
	'cancelled',
] as const satisfies Delivery[]
