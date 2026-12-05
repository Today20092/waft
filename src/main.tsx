import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { RouterProvider } from 'react-router-dom'
import { IS_TAURI } from '@/lib/platform'
import { router } from '@/routes/routes'
import './index.css'

if (IS_TAURI) {
	// Webview errors go to the same log file and logcat as the Rust side.
	void import('@tauri-apps/plugin-log').then(({ error, info }) => {
		// TEMP(waft): why a cold-start link's sheet doesn't stay open on iOS.
		const t0 = performance.now()
		const at = () =>
			`${Math.round(performance.now() - t0)}ms ${document.readyState} ${document.visibilityState}`
		document.addEventListener('visibilitychange', () => {
			void info(`webview: visibility ${at()}`)
		})
		window.addEventListener('popstate', () => {
			void info(`webview: popstate ${at()} ${JSON.stringify(history.state)}`)
		})
		const push = history.pushState.bind(history)
		history.pushState = (state, unused, url) => {
			void info(`webview: pushState ${at()} ${JSON.stringify(state)}`)
			push(state, unused, url)
		}
		for (const ms of [2000, 6000])
			setTimeout(() => {
				const p = document.querySelector<HTMLElement>(
					'[data-slot=drawer-popup]'
				)
				const s = p && getComputedStyle(p)
				const r = p?.getBoundingClientRect()
				void info(
					`webview: drawer ${at()} ${
						p
							? `top ${r?.top} h ${r?.height} transform ${s?.transform} opacity ${s?.opacity} visibility ${s?.visibility} attrs ${[...p.attributes].map((a) => a.name).join(',')} anims ${p
									.getAnimations()
									.map((a) => a.playState)
									.join(',')}`
							: 'none'
					}`
				)
			}, ms)
		const back = history.back.bind(history)
		history.back = () => {
			void info(`webview: back ${at()}`)
			back()
		}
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
