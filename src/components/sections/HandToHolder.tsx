import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	type DeviceKind,
	errorMessage,
	type HandOver,
	type OutboxEntry,
	useClient,
	type WakeStage,
} from '@/core'
import { useTranslation } from '@/i18n'
import { percent } from '@/lib/format'

/** The core's note on a send whose files moved or were deleted (`outbox::FILES_GONE`). */
export const FILES_GONE =
	"The file was moved or deleted, so this can't be sent again"

/**
 * My own desktop that holds sends and is online now, one on this network
 * first: where "Hand to …" sends go (ADR 0013, "take sends right away").
 */
export function myHolder(contacts: Contact[] | undefined): Contact | undefined {
	const mine = (contacts ?? []).filter(
		(c) => c.kind === 'myDevice' && c.holds && c.online && !c.blocked
	)
	return mine.find((c) => c.route === 'local') ?? mine[0]
}

/**
 * What a send going to, or kept on, my own desktop says: "Copying to Office
 * PC… 40%", then "Held on Office PC · you can close Waft". `undefined` for
 * any other state, and for a contact's desktop.
 */
export function handOverStatus(
	entry: Pick<OutboxEntry, 'state' | 'note'> | undefined,
	contacts: Contact[] | undefined,
	t: ReturnType<typeof useTranslation>['t']
): string | undefined {
	const state = entry?.state
	if (state?.kind === 'copying')
		return t('handOver.copying', {
			holder: state.holderName,
			percent: percent(state.done, state.total),
		})
	const mine = (id: string) =>
		contacts?.some((c) => c.id === id && c.kind === 'myDevice')
	if (state?.kind === 'held' && mine(state.holder))
		return heldStatus(entry, '', contacts, t)
	return undefined
}

/**
 * What a held send says: the core's note when it has one ("Couldn't reach
 * Sara from this device, so Office PC is delivering it"), else where it is
 * held, a second copy too: "Held on Office PC and Laptop · you can close
 * Waft" on my own desktops, "Held on Sam’s PC: delivers when Sara is online"
 * on a contact's. `undefined` for any other state.
 */
export function heldStatus(
	entry: Pick<OutboxEntry, 'state' | 'note'> | undefined,
	name: string,
	contacts: Contact[] | undefined,
	t: ReturnType<typeof useTranslation>['t']
): string | undefined {
	const state = entry?.state
	if (state?.kind !== 'held') return undefined
	if (entry?.note) return entry.note
	const holder = state.holderName
	const other = state.copies?.[0]?.holderName
	const mine = contacts?.some(
		(c) => c.id === state.holder && c.kind === 'myDevice'
	)
	if (mine)
		return other
			? t('handOver.heldTwice', { holder, other })
			: t('handOver.held', { holder })
	return other
		? t('outboxScreen.heldTwice', { holder, other, name })
		: t('outboxScreen.held', { holder, name })
}

/**
 * What a send waiting for an offline contact says, from where the core's wake
 * of them stands (#399): "Waking Sara’s phone…", then that it didn't answer.
 * `devices` counts the person's devices it may go to.
 */
export function waitingStatus(
	wake: WakeStage,
	name: string,
	devices: number,
	kind: DeviceKind | undefined,
	t: ReturnType<typeof useTranslation>['t']
): string {
	// Only phones and tablets give a push ID, so only they are woken.
	const device = t(
		kind === 'tablet' ? 'outboxScreen.tablet' : 'outboxScreen.phone'
	)
	if (devices > 1)
		return t(
			wake === 'waking' ? 'outboxScreen.wakingAny' : 'outboxScreen.firstOnline',
			{ name }
		)
	if (wake === 'waking') return t('outboxScreen.waking', { name, device })
	if (wake === 'noAnswer') return t('outboxScreen.noAnswer', { name, device })
	return t('outboxScreen.backOnline', { name })
}

/** "Omar and Sara", "Omar, Sara and 2 more": who a hand-over is for. */
export function namesOf(
	names: string[],
	t: ReturnType<typeof useTranslation>['t']
): string {
	const shown =
		names.length > 3
			? [...names.slice(0, 2), t('handOver.more', { count: names.length - 2 })]
			: names
	return new Intl.ListFormat('en', { type: 'conjunction' }).format(shown)
}

/** "You can close Waft. Office PC delivers to Omar and Sara when they’re online." */
export function handHint(
	holder: Contact,
	names: string[],
	t: ReturnType<typeof useTranslation>['t']
): string {
	return names.length === 1
		? t('handOver.hint', { holder: holder.name, name: names[0] ?? '' })
		: t('handOver.hintMany', { holder: holder.name, names: namesOf(names, t) })
}

/**
 * "Hand to Office PC": gives a send to my own desktop, for each person it
 * still waits for (one copy each, as each is sealed to its person). No pop-up.
 */
export function HandButton({
	holder,
	sends,
	names,
	size = 'sm',
	primary = false,
}: {
	holder: Contact
	sends: HandOver[]
	/** Who the sends are for, for the button's label. */
	names: string[]
	/** `lg` in a footer, beside its other actions. */
	size?: 'sm' | 'lg'
	/** The screen's main action (the Sending screen's footer). */
	primary?: boolean
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [busy, setBusy] = useState(false)
	const hand = () => {
		setBusy(true)
		// One person's failure doesn't stop the others.
		Promise.allSettled(sends.map((send) => client.handToHolder(send)))
			.then((results) => {
				const failed = results.find((r) => r.status === 'rejected')
				if (failed)
					toastManager.add({
						title: t('contacts.failed'),
						description: errorMessage(failed.reason),
						type: 'error',
					})
			})
			.finally(() => setBusy(false))
	}
	return (
		<Button
			size={size}
			variant={primary ? 'default' : 'outline'}
			className="rounded-full"
			disabled={busy}
			aria-label={t('handOver.label', {
				holder: holder.name,
				name: namesOf(names, t),
			})}
			onClick={hand}
		>
			{t('handOver.button', { holder: holder.name })}
		</Button>
	)
}
