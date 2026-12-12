import { useState } from 'react'
import {
	type Recipient,
	type RecipientResult,
	recipientKey,
	useClient,
} from '@/core'
import { useTranslation } from '@/i18n'
import { mayHaveArrived } from '@/lib/recovery'

interface Check {
	busy?: boolean
	/** What is known now, when the answer settled nothing. */
	note?: string
	/** Asking didn't settle it: what's left is to send it again. */
	inconclusive?: boolean
}

/** Asks a recipient's device how a send ended there, when its last reply was
 * lost (#589). The answer itself changes the send's results, in the core. */
export function useDeliveryCheck() {
	const { t } = useTranslation()
	const client = useClient()
	const [checks, setChecks] = useState<Record<string, Check>>({})
	const [said, say] = useState('')
	const keyOf = (id: string, to: Recipient) => `${id} ${recipientKey(to)}`

	return {
		/** The latest news, for a live region. */
		said,
		/** How the check of one recipient stands; undefined once there is
		 * nothing to ask about. */
		of: (id: string, to: Recipient, result: RecipientResult | undefined) =>
			mayHaveArrived(result) ? (checks[keyOf(id, to)] ?? {}) : undefined,
		check: async (id: string, to: Recipient) => {
			const key = keyOf(id, to)
			if (checks[key]?.busy) return
			const set = (state: Check, news = state.note ?? '') => {
				setChecks((c) => ({ ...c, [key]: state }))
				say(news)
			}
			set({ busy: true, note: t('deliveryCheck.asking') })
			const answer = await client.checkDelivery(id, to).catch(() => 'failed')
			if (answer === 'settled') return set({}, t('deliveryCheck.settled'))
			set({
				note: t(`deliveryCheck.${answer}` as 'deliveryCheck.unknown'),
				inconclusive: answer !== 'saving',
			})
		},
	}
}
