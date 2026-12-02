import { createContext, useContext } from 'react'
import { useNavigate } from 'react-router-dom'
import { type UseSenderReturn, useSender } from '@/hooks/useSender'

const SenderContext = createContext<UseSenderReturn | null>(null)

/** Keeps the share lifecycle alive across routes (e.g. settings) so completions and progress are not dropped. */
export function SenderProvider({ children }: { children: React.ReactNode }) {
	// The core retries Outbox sends itself; the UI no longer runs them.
	const navigate = useNavigate()
	// Shared or dropped files open the Send screen, wherever the app was.
	const sender = useSender(() => navigate('/'))
	return (
		<SenderContext.Provider value={sender}>{children}</SenderContext.Provider>
	)
}

export function useSenderContext(): UseSenderReturn {
	const context = useContext(SenderContext)
	if (!context) {
		throw new Error('useSenderContext must be used within SenderProvider')
	}
	return context
}
