// What the Mac menu bar panel shows for each person. Pure: no React, no DOM.

import {
	type Contact,
	type OutboxEntry,
	recipientKey,
	type Transfers,
	type TransferView,
} from '@/core'
import { waitingSends } from '@/lib/activity'
import { inSendOrder, onePerPerson } from '@/lib/people'

/** What is going on with one person; `null` most of the time. */
export type PanelActivity =
	| { kind: 'asking' | 'moving'; view: TransferView; percent: number }
	/** They want to send something here, and nobody answered yet. */
	| { kind: 'offered'; view: TransferView }
	| { kind: 'done' | 'declined' | 'failed'; view: TransferView }
	| { kind: 'waiting'; entry: OutboxEntry }

export interface PanelPerson {
	/** The device a send is addressed to. */
	to: Contact
	/** All their paired devices; a send asks on each one online (#309). */
	devices: Contact[]
	activity: PanelActivity | null
}

/**
 * @param since When the panel opened: how an earlier transfer ended is no news.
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
			const entry = waitingSends(outbox).find((e) =>
				devices.some((d) => d.id === e.contact)
			)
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
	if (view.outcome) {
		if (view.startedAtMs < since || view.outcome.kind === 'cancelled')
			return null
		if (states.includes('done') || view.outcome.kind === 'completed')
			return { kind: 'done', view }
		return { kind: states.includes('declined') ? 'declined' : 'failed', view }
	}
	// Their other devices stop asking once one accepts: follow that one.
	const moving = keys.find((key) => view.progress[key]?.done)
	const { done, total } = (moving && view.progress[moving]) || view
	if (view.direction === 'receive' && !moving) return { kind: 'offered', view }
	return moving || states.includes('transferring')
		? {
				kind: 'moving',
				view,
				percent: total ? Math.min(100, Math.floor((done / total) * 100)) : 0,
			}
		: { kind: 'asking', view, percent: 0 }
}
