import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	errorMessage,
	type HandOver,
	type OutboxState,
	useClient,
} from '@/core'
import { useTranslation } from '@/i18n'
import { percent } from '@/lib/format'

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
	state: OutboxState | undefined,
	contacts: Contact[] | undefined,
	t: ReturnType<typeof useTranslation>['t']
): string | undefined {
	if (state?.kind === 'copying')
		return t('handOver.copying', {
			holder: state.holderName,
			percent: percent(state.done, state.total),
		})
	const mine = (id: string) =>
		contacts?.some((c) => c.id === id && c.kind === 'myDevice')
	if (state?.kind === 'held' && mine(state.holder))
		return t('handOver.held', { holder: state.holderName })
	return undefined
}

/** "Hand to Office PC": gives one waiting send to my own desktop. No pop-up. */
export function HandButton({
	holder,
	send,
	name,
	size = 'sm',
}: {
	holder: Contact
	send: HandOver
	/** Who the send is for, for the button's label. */
	name: string
	/** `lg` in a sheet's footer, beside its other actions. */
	size?: 'sm' | 'lg'
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [busy, setBusy] = useState(false)
	const hand = () => {
		setBusy(true)
		client
			.handToHolder(send)
			.catch((e: unknown) =>
				toastManager.add({
					title: t('contacts.failed'),
					description: errorMessage(e),
					type: 'error',
				})
			)
			.finally(() => setBusy(false))
	}
	return (
		<Button
			size={size}
			variant="outline"
			className="rounded-full"
			disabled={busy}
			aria-label={t('handOver.label', { holder: holder.name, name })}
			onClick={hand}
		>
			{t('handOver.button', { holder: holder.name })}
		</Button>
	)
}
