import { useState } from 'react'
import { useLocation } from 'react-router-dom'

/** A new navigation to the same page replaces its detail selection in
 * this render, before ExternalLinks acknowledges the destination. */
export function useRouteDetail(initial: string | null = null) {
	const { key } = useLocation()
	const [entry, setEntry] = useState(key)
	const [id, setId] = useState<string | null>(initial)
	if (entry !== key) {
		setEntry(key)
		setId(initial)
	}
	return [id, setId] as const
}
