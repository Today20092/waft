import { createBrowserRouter, useNavigate } from 'react-router-dom'
import { RootLayout } from '@/components/layouts/RootLayout'
import { ContactsPage } from './contacts'
import { HistoryPage2 } from './history-v2'
import { MePage } from './me'
import { NotFoundPage } from './notfound'
import { OutboxPage } from './outbox'
import { ReceivePage } from './receive'
import { SendPage } from './send'
import { SettingsPage2 } from './settings-v2'

function ContactsRoute() {
	const navigate = useNavigate()
	return (
		<ContactsPage
			onOpenMe={() => navigate('/me')}
			onSend={(sendTo) => navigate('/', { state: { sendTo } })}
		/>
	)
}

export const router = createBrowserRouter([
	{
		path: '/',
		Component: RootLayout,
		children: [
			{ index: true, Component: SendPage },
			{ path: 'receive', Component: ReceivePage },
			{ path: 'history', Component: HistoryPage2 },
			{ path: 'contacts', Component: ContactsRoute },
			// A pairing link opened in the browser (usewaft.app/pair#…): Contacts, with the pair prompt over it.
			{ path: 'pair', Component: ContactsRoute },
			{ path: 'me', Component: MePage },
			{ path: 'outbox', Component: OutboxPage },
			{ path: 'settings/*', Component: SettingsPage2 },
		],
	},
	// The UX gallery (/__ux), dev builds only.
	...(import.meta.env.DEV
		? [
				{
					path: '/__ux',
					lazy: async () => ({
						Component: (await import('@/ux-prototype/UxGallery')).default,
					}),
				},
			]
		: []),
	{ path: '*', Component: NotFoundPage },
])
