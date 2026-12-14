import { useCallback, useEffect, useRef, useState } from 'react'
import { useClient } from './react'
import type { Permission, Permissions } from './types'

/**
 * What the system allows Waft (notifications, the local network) and a way to
 * ask. Checks again whenever the app comes back on screen, as it does after
 * the system dialog or Android's settings page, or its window gets the focus
 * back: System Settings on a Mac need not cover it. Unset until the first check.
 */
export function usePermissions() {
	const client = useClient()
	const [permissions, setPermissions] = useState<Permissions>()

	// The answer that opened Settings can arrive after the new permission
	// check on return. Only the newest request may update the screen.
	const latest = useRef(0)
	const read = useCallback(
		(permission?: Permission) => {
			const request = ++latest.current
			const result = permission
				? client.askPermission(permission)
				: client.permissions()
			return result.then(
				(value) => {
					if (request === latest.current) setPermissions(value)
					return value
				},
				() => undefined
			)
		},
		[client]
	)

	useEffect(() => {
		void read()
		const onVisible = () => {
			if (document.visibilityState === 'visible') void read()
		}
		document.addEventListener('visibilitychange', onVisible)
		window.addEventListener('focus', onVisible)
		return () => {
			latest.current++
			document.removeEventListener('visibilitychange', onVisible)
			window.removeEventListener('focus', onVisible)
		}
	}, [read])

	return { permissions, ask: read }
}
