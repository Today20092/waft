// First: a link's secret leaves the address bar before anything else loads.
import '@/lib/link-capture'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { RouterProvider } from 'react-router-dom'
import { restoreAppearance } from '@/lib/accent'
import { IS_TAURI } from '@/lib/platform'
import { router } from '@/routes/routes'
import './index.css'

if (location.pathname !== '/__ux') restoreAppearance()

if (IS_TAURI) {
	// Webview errors go to the same log file and logcat as the Rust side.
	void import('@tauri-apps/plugin-log').then(({ error }) => {
		window.addEventListener('error', (e) => {
			void error(
				`webview: ${e.message} at ${e.filename}:${e.lineno}\n${e.error?.stack ?? ''}`
			)
		})
		window.addEventListener('unhandledrejection', (e) => {
			void error(
				`webview: unhandled rejection ${e.reason?.stack ?? String(e.reason)}`
			)
		})
	})
}

// After a deploy, an open tab asks for lazy files that are gone: reload to get the new ones.
window.addEventListener('vite:preloadError', () => window.location.reload())

const root = document.getElementById('root')
if (!root) throw new Error('index.html has no #root')

createRoot(root).render(
	<StrictMode>
		<RouterProvider router={router} />
	</StrictMode>
)
