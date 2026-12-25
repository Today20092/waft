// What the Mac menu bar panel shows for each person. Pure: no React, no DOM.

import {
	type Contact,
	type OutboxEntry,
	type RecipientState,
	recipientKey,
	type Transfers,
	type TransferView,
} from '@/core'
import { inSendOrder, onePerPerson } from '@/lib/people'

/** What is going on with one person; `null` most of the time. */
export type PanelActivity =
	| { kind: 'asking' | 'moving'; view: TransferView; percent: number }
	/** They want to send something here, and nobody answered yet. */
	| { kind: 'offered'; view: TransferView }
	| { kind: 'done' | 'declined' | 'noAnswer' | 'failed'; view: TransferView }
	| { kind: 'waiting'; entry: OutboxEntry }

export interface PanelPerson {
	/** The device a send is addressed to. */
	to: Contact
	/** All their paired devices; a send asks on each one online (#309). */
	devices: Contact[]
	activity: PanelActivity | null
}

/** The states that end a send for one recipient. */
const ENDS: RecipientState['kind'][] = [
	'done',
	'declined',
	'partial',
	'failed',
	'queued',
]

/**
 * @param outbox The sends waiting in the Outbox, standby copies left out.
 * @param since When the panel opened: a transfer that ended before is no news.
 */
export function panelPeople({
	contacts,
	transfers,
	outbox,
	query,
	since,
}: {
	contacts: Contact[]
	transfers: Transfers
	outbox?: OutboxEntry[]
	query: string
	since: number
}): PanelPerson[] {
	const words = query.trim().toLowerCase()
	const latest = Object.values(transfers).sort(
		(a, b) => b.startedAtMs - a.startedAtMs
	)
	return onePerPerson(inSendOrder(contacts))
		.filter(({ devices }) =>
			devices.some((d) => d.name.toLowerCase().includes(words))
		)
		.map(({ to, devices }) => {
			const activities = latest.flatMap(
				(view) => activityWith(view, devices, since) ?? []
			)
			const entry = outbox?.find((e) => devices.some((d) => d.id === e.contact))
			return {
				to,
				devices,
				activity:
					activities.find((a) => a.kind === 'moving' || a.kind === 'asking') ??
					activities[0] ??
					(entry ? { kind: 'waiting', entry } : null),
			}
		})
}

function activityWith(
	view: TransferView,
	devices: Contact[],
	since: number
): PanelActivity | null {
	const keys = devices
		.map((d) => recipientKey({ kind: 'contact', id: d.id }))
		.filter((key) => view.recipients.some((to) => recipientKey(to) === key))
	if (!keys.length) return null
	const states = keys.map((key) => view.states[key]?.kind)
	const receiving = view.direction === 'receive'
	if (view.outcome) {
		if ((view.endedAtMs ?? 0) < since || view.outcome.kind === 'cancelled')
			return null
		// Turned down here, so no news.
		if (receiving && view.outcome.kind === 'declined') return null
	}
	// A send to several people can be over for one of them before it ends.
	const over = states.length > 0 && states.every((s) => s && ENDS.includes(s))
	if (view.outcome || over) {
		if (states.includes('done')) return { kind: 'done', view }
		if (states.includes('declined')) return { kind: 'declined', view }
		// The Outbox has it now.
		if (states.includes('queued')) return null
		const unanswered = keys.some((key) => {
			const state = view.states[key]
			return state?.kind === 'failed' && state.error.kind === 'noAnswer'
		})
		if (unanswered) return { kind: 'noAnswer', view }
		return {
			kind: view.outcome?.kind === 'completed' ? 'done' : 'failed',
			view,
		}
	}
	// Their other devices stop asking once one accepts: follow that one.
	const moving = keys.find((key) => view.progress[key]?.done)
	const { done, total } = (moving && view.progress[moving]) || view
	if (moving || states.includes('transferring'))
		return {
			kind: 'moving',
			view,
			percent: total ? Math.min(100, Math.floor((done / total) * 100)) : 0,
		}
	return receiving
		? { kind: 'offered', view }
		: { kind: 'asking', view, percent: 0 }
}

/** Whether stopping this person's transfer stops nobody else's. */
export function canStop({ activity, devices }: PanelPerson): boolean {
	if (activity?.kind === 'waiting') return true
	if (activity?.kind !== 'moving' && activity?.kind !== 'asking') return false
	const theirs = devices.map((d) => recipientKey({ kind: 'contact', id: d.id }))
	return activity.view.recipients.every((to) =>
		theirs.includes(recipientKey(to))
	)
}
