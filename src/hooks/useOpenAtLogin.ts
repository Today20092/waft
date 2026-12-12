import { useEffect, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { markAnswered, OPEN_AT_LOGIN } from '@/lib/answered'
import { IS_MOBILE, IS_TAURI } from '@/lib/platform'

/**
 * Open at login (desktop only). The OS keeps it, so it is read from there, not
 * from Settings, and shows whatever the OS reports after a change. `on` is
 * `null` until read, and where there is no such switch.
 */
export function useOpenAtLogin() {
	const { t } = useTranslation()
	const client = useClient()
	const [on, setOn] = useState<boolean | null>(null)

	useEffect(() => {
		if (!IS_TAURI || IS_MOBILE) return
		let current = true
		client.openAtLogin().then(
			(value) => current && setOn(value),
			() => {}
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
