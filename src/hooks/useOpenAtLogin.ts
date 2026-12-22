import { useEffect, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient, type WaftClient } from '@/core'
import { useTranslation } from '@/i18n'
import { markAnswered, OPEN_AT_LOGIN } from '@/lib/answered'
import { IS_MOBILE, IS_TAURI } from '@/lib/platform'

/** The last answer, so a screen opened again draws its row at once. */
const last = new WeakMap<WaftClient, boolean>()

/**
 * Open at login (desktop only). The OS keeps it, so it is read from there, not
 * from Settings, and shows whatever the OS reports after a change. `on` is
 * `null` until read, and where there is no such switch.
 */
export function useOpenAtLogin() {
	const { t } = useTranslation()
	const client = useClient()
	const [on, setOn] = useState<boolean | null>(() => last.get(client) ?? null)

	useEffect(() => {
		if (!IS_TAURI || IS_MOBILE) return
		let current = true
		client.openAtLogin().then(
			(value) => {
				last.set(client, value)
				if (current) setOn(value)
			},
			() => {
				// Not known any more: no switch, rather than an old answer.
				last.delete(client)
				if (current) setOn(null)
			}
		)
		return () => {
			current = false
		}
	}, [client])

	const set = (next: boolean) => {
		setOn(next)
		client.setOpenAtLogin(next).then(
			(value) => {
				// Chosen here: the one-time question has its answer.
				markAnswered(OPEN_AT_LOGIN)
				last.set(client, value)
				setOn(value)
			},
			(e) => {
				setOn(!next)
				toastManager.add({
					title: t('contacts.failed'),
					description: errorMessage(e),
					type: 'error',
				})
			}
		)
	}
	return { on, set }
}
