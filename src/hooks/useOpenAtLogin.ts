import { useEffect, useRef, useState } from 'react'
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
	// Counts reads and changes: a read that began before a change must not undo it.
	const latest = useRef(0)

	useEffect(() => {
		if (!IS_TAURI || IS_MOBILE) return
		const read = () => {
			const request = ++latest.current
			client.openAtLogin().then(
				(value) => {
					if (request !== latest.current) return
					last.set(client, value)
					setOn(value)
				},
				() => {
					if (request !== latest.current) return
					// Not known any more: no switch, rather than an old answer.
					last.delete(client)
					setOn(null)
				}
			)
		}
		read()
		// Back from the system's settings, where it can change too.
		window.addEventListener('focus', read)
		return () => {
			latest.current++
			window.removeEventListener('focus', read)
		}
	}, [client])

	const set = (next: boolean) => {
		latest.current++
		setOn(next)
		client.setOpenAtLogin(next).then(
			(value) => {
				// Chosen here: the one-time question has its answer.
				markAnswered(OPEN_AT_LOGIN)
				latest.current++
				last.set(client, value)
				setOn(value)
				if (next && !value)
					toastManager.add({
						title: t('openAtLogin.blockedTitle'),
						description: t('openAtLogin.blocked'),
						type: 'error',
					})
			},
			(e) => {
				latest.current++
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
