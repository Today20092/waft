import { useCallback, useEffect, useState } from 'react'
import { useClient } from './react'
import type { Permission, Permissions } from './types'

/**
 * What the system allows Waft (notifications, the local network) and a way to
 * ask. Checks again whenever the app comes back on screen, as it does after
 * the system dialog or Android's settings page. Unset until the first check.
 */
export function usePermissions() {
	const client = useClient()
	const [permissions, setPermissions] = useState<Permissions>()

	useEffect(() => {
		let live = true
		const check = () =>
			client.permissions().then(
				(p) => live && setPermissions(p),
				() => {}
			)
		void check()
		const onVisible = () => {
			if (document.visibilityState === 'visible') void check()
		}
		document.addEventListener('visibilitychange', onVisible)
		return () => {
			live = false
			document.removeEventListener('visibilitychange', onVisible)
		}
	}, [client])

	const ask = useCallback(
		(permission: Permission) =>
			client.askPermission(permission).then(
				(answer) => {
					setPermissions(answer)
					return answer
				},
				() => undefined
			),
		[client]
	)

	return { permissions, ask }
}
