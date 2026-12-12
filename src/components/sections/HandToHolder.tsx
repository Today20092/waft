import { useEffect, useState } from 'react'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import { type Contact, errorMessage, type HandOver, useClient } from '@/core'
import { useTranslation } from '@/i18n'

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
	t: ReturnType<typeof useTranslation>['t'],
	turnOn = false
): string {
	if (turnOn)
		return names.length === 1
			? t('handOver.turnOnHint', { holder: holder.name, name: names[0] ?? '' })
			: t('handOver.turnOnHintMany', {
					holder: holder.name,
					names: namesOf(names, t),
				})
	return names.length === 1
		? t('handOver.hint', { holder: holder.name, name: names[0] ?? '' })
		: t('handOver.hintMany', { holder: holder.name, names: namesOf(names, t) })
}

/**
 * "Hand to Office PC": gives a send to my own desktop, for each person it
 * still waits for (one copy each, as each is sealed to its person). No pop-up.
 * With `turnOn` the desktop doesn't hold yet: "Let Office PC hold it" turns
 * that on there first (#571).
 */
export function HandButton({
	holder,
	sends,
	names,
	size = 'sm',
	primary = false,
	turnOn = false,
	onTurnOnFailed,
}: {
	holder: Contact
	sends: HandOver[]
	/** Who the sends are for, for the button's label. */
	names: string[]
	/** `lg` in a footer, beside its other actions. */
	size?: 'sm' | 'lg'
	/** The screen's main action (the Sending screen's footer). */
	primary?: boolean
	turnOn?: boolean
	/** Says why beside the button, or '' once that no longer holds; the send
	 * keeps waiting here. */
	onTurnOnFailed?: (reason: string) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [busy, setBusy] = useState(false)
	// The reason goes away with the offer.
	useEffect(() => () => onTurnOnFailed?.(''), [onTurnOnFailed])
	const hand = async () => {
		setBusy(true)
		onTurnOnFailed?.('')
		if (turnOn)
			try {
				await client.turnOnHolding(holder.id)
			} catch (error) {
				onTurnOnFailed?.(errorMessage(error))
				return setBusy(false)
			}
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
			aria-label={t(turnOn ? 'handOver.turnOnLabel' : 'handOver.label', {
				holder: holder.name,
				name: namesOf(names, t),
			})}
			onClick={hand}
		>
			{t(turnOn ? 'handOver.turnOn' : 'handOver.button', {
				holder: holder.name,
			})}
		</Button>
	)
}
