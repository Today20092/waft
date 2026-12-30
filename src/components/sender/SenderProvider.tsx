import { createContext, useContext } from 'react'
import { useNavigate } from 'react-router-dom'
import { paths } from '@/components/layouts/AppNav'
import { DropOverlay } from '@/components/sections/DropOverlay'
import { useFileDrop } from '@/hooks/useFileDrop'
import { type UseSenderReturn, useSender } from '@/hooks/useSender'

/** The app-wide sender, and whether files are being dragged over the window. */
type Sender = UseSenderReturn & { dragging: boolean }

const SenderContext = createContext<Sender | null>(null)

/** Keeps the share lifecycle alive across routes (e.g. settings) so completions and progress are not dropped. */
export function SenderProvider({ children }: { children: React.ReactNode }) {
	// The core retries Outbox sends itself; the UI no longer runs them.
	const navigate = useNavigate()
	// Shared or dropped files open the Send screen, wherever the app was. Straight
	// there: the web's redirect from / would drop who was picked on it.
	const sender = useSender(() => navigate(paths.send))
	const dragging = useFileDrop((items) =>
		sender.receive({ items, to: null, unreadable: 0 })
	)
	return (
		<SenderContext.Provider value={{ ...sender, dragging }}>
			{children}
			<DropOverlay show={dragging} />
		</SenderContext.Provider>
	)
}

export function useSenderContext(): Sender {
	const context = useContext(SenderContext)
	if (!context) {
		throw new Error('useSenderContext must be used within SenderProvider')
	}
	return context
}
