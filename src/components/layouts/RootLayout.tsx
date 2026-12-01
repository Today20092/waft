import { useEffect } from 'react'
import { Outlet } from 'react-router-dom'
import { CorePrompts } from '@/components/sections/CorePrompts'
import { SenderProvider } from '@/components/sender/SenderProvider'
import { ToastProvider } from '@/components/ui/toast'
import { CoreProvider, TransfersProvider, useSettings } from '@/core'

/** Applies the Theme setting: `data-theme` overrides the system choice. */
function ThemeSync() {
	const theme = useSettings().data?.theme
	useEffect(() => {
		const root = document.documentElement
		if (!theme || theme === 'system') delete root.dataset.theme
		else root.dataset.theme = theme
	}, [theme])
	return null
}

/** Every screen: the core client, live transfers, the app-wide sender, toasts. */
export function RootLayout() {
	return (
		<CoreProvider>
			<TransfersProvider>
				<SenderProvider>
					<ToastProvider>
						<ThemeSync />
						<CorePrompts />
						<div className="h-dvh">
							<Outlet />
						</div>
					</ToastProvider>
				</SenderProvider>
			</TransfersProvider>
		</CoreProvider>
	)
}
