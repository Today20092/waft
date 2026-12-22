import { createBrowserRouter, Navigate, useNavigate } from 'react-router-dom'
import { RootLayout } from '@/components/layouts/RootLayout'
import { WAITING_ID } from '@/components/sections/WaitingToSend'
import { ContactsPage } from './contacts'
import { DevicesPage } from './devices'
import { HistoryPage } from './history'
import { HoldingPage } from './holding'
import { NotFoundPage } from './notfound'
import { ReceivePage } from './receive'
import { SendPage } from './send'
import { SettingsPage } from './settings'

function ContactsRoute() {
	const navigate = useNavigate()
	return (
		<ContactsPage
			onOpenMe={() => navigate('/me')}
			onOpenMap={() => navigate('/devices')}
			onSend={(sendTo) => navigate('/', { state: { sendTo } })}
		/>
	)
}

function DevicesRoute() {
	const navigate = useNavigate()
	return (
		<DevicesPage onSend={(sendTo) => navigate('/', { state: { sendTo } })} />
	)
}

export const router = createBrowserRouter([
	{
		path: '/',
		Component: RootLayout,
		children: [
			{ index: true, Component: SendPage },
			{ path: 'receive', Component: ReceivePage },
			{ path: 'history', Component: HistoryPage },
			{ path: 'contacts', Component: ContactsRoute },
			// A pairing link opened in the browser (usewaft.app/pair#…): Contacts, with the pair prompt over it.
			{ path: 'pair', Component: ContactsRoute },
			// A request link opened in the browser (usewaft.app/request#…): ExternalLinks opens Send for it.
			{ path: 'request', Component: SendPage },
			{ path: 'devices', Component: DevicesRoute },
			{
				path: 'me',
				lazy: async () => ({ Component: (await import('./me')).MePage }),
			},
			// Old links to the Outbox: it lives in History now (#447).
			{
				path: 'outbox',
				element: <Navigate to={`/history#${WAITING_ID}`} replace />,
			},
			{ path: 'settings/holding', Component: HoldingPage },
			// Rarely opened, and never in a browser: loaded when opened.
			{
				path: 'settings/apps',
				lazy: async () => ({
					Component: (await import('./apps')).AppsPage,
				}),
			},
			{ path: 'settings/*', Component: SettingsPage },
		],
	},
	// The Mac's menu bar panel, in its own window.
	{
		path: '/panel',
		lazy: async () => ({ Component: (await import('./panel')).PanelPage }),
	},
	// The UX gallery (/__ux), dev builds only.
	...(import.meta.env.DEV
		? [
				{
					path: '/__ux',
					lazy: async () => ({
						// biome-ignore lint/style/noRestrictedImports: the gallery's one entry, lazy and DEV-only.
						Component: (await import('@/ux-prototype/UxGallery')).default,
					}),
				},
			]
		: []),
	{ path: '*', Component: NotFoundPage },
])
