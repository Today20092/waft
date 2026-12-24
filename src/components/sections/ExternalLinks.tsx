import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useEffect,
	useRef,
	useState,
} from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Spinner } from '@/components/ui/spinner'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { appLink } from '@/lib/get-app'
import { IS_WEB } from '@/lib/platform'
import { StatusNotice } from './StatusNotice'

const Acknowledge = createContext<((token: number) => void) | null>(null)

/** `waft://history#running`: whichever transfer runs, when only one does. */
export const RUNNING = 'running'

/** People and History can reuse a route while replacing its details.
 * Acknowledge only when the selected list or dialog has mounted. */
export function useExternalLinkTarget(ready: boolean) {
	const acknowledge = useContext(Acknowledge)
	const token = useLocation().state?.externalLink
	useEffect(() => {
		if (ready && token != null) acknowledge?.(token)
	}, [acknowledge, ready, token])
}

export function ExternalLinkTarget() {
	useExternalLinkTarget(true)
	return null
}

/**
 * Opens `waft://` links from outside the app (a scanned QR code, a tapped
 * link). A share link fills in Receive, where the person picks where it
 * saves. A request link opens Send, aimed at its maker. A pairing link asks first: any web page can link one, and pairing
 * lets that device see when this one is online and send it files.
 */
export function ExternalLinks({ children }: { children?: ReactNode }) {
	const client = useClient()
	const navigate = useNavigate()
	const { t } = useTranslation()
	const [invite, setInvite] = useState<string | null>(null)

	// Keep the subscription through route changes. An interrupted render
	// must leave its link in the native buffer for the next window.
	const location = useLocation()
	const go = useRef(navigate)
	const sequence = useRef(0)
	const pending = useRef<{
		token: number
		rendered: () => void
		invite?: string
	} | null>(null)
	const acknowledge = useCallback((token: number) => {
		const target = pending.current
		if (!target || target.token !== token) return
		pending.current = null
		target.rendered()
	}, [])
	useEffect(() => {
		go.current = navigate
		const target = pending.current
		if (!target) return
		if (target.invite) {
			if (invite === target.invite) acknowledge(target.token)
		} else if (
			location.pathname !== '/contacts' &&
			location.pathname !== '/history'
		) {
			acknowledge(location.state?.externalLink)
		}
	}, [location, navigate, invite, acknowledge])

	useEffect(
		() =>
			client.onExternalLink((url, rendered) => {
				const token = ++sequence.current
				const pair = !url.startsWith('waft://prompt#') && url.includes('pair#')
				pending.current = rendered
					? { token, rendered, invite: pair ? url : undefined }
					: null
				if (pair) {
					setInvite(url)
					return
				}
				const open = (path: string, state?: Record<string, string>) =>
					go.current(path, { state: { ...state, externalLink: token } })
				if (url.startsWith('waft://prompt#'))
					open('/history', { prompt: url.split('#')[1] })
				else if (url === 'waft://people') open('/contacts')
				else if (url === 'waft://add') open('/contacts', { add: 'person' })
				else if (url === 'waft://settings') open('/settings')
				else if (url === 'waft://waiting')
					open('/history', { row: RUNNING, waiting: 'yes' })
				else if (url === 'waft://history') open('/history')
				else if (url.startsWith('waft://history#'))
					open('/history', { row: url.split('#')[1] })
				else if (url.includes('request#'))
					open(IS_WEB ? '/request' : '/', { request: url })
				else open('/receive', { link: url })
			}),
		[client]
	)

	const [busy, setBusy] = useState(false)
	const [failed, setFailed] = useState<string | null>(null)
	const close = () => {
		setInvite(null)
		setFailed(null)
	}

	// Stays open while pairing, so there's a visible "connecting" and any
	// failure shows here, where the person just tapped.
	const pair = async (url: string) => {
		setBusy(true)
		setFailed(null)
		try {
			const contact = await client.pairByLink(url)
			close()
			navigate('/contacts')
			toastManager.add({
				title: t('contacts.add.added', { name: contact.name }),
				type: 'success',
			})
		} catch (error) {
			setFailed(errorMessage(error))
		} finally {
			setBusy(false)
		}
	}

	const pairing = (
		<Drawer open={!!invite} onOpenChange={(o) => !o && !busy && close()}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('externalLink.pairTitle')}</DrawerTitle>
					<DrawerDescription>{t('externalLink.pairBody')}</DrawerDescription>
				</DrawerHeader>
				{(busy || failed) && (
					<div className="px-6 text-sm" aria-live="polite">
						{busy ? (
							<TextShimmer className="text-sm">
								{t('contacts.add.finding')}
							</TextShimmer>
						) : (
							<StatusNotice
								tone="error"
								title={t('settings.devices.pairFailed')}
							>
								<p>{failed}</p>
								<p>{t('externalLink.askAgain')}</p>
							</StatusNotice>
						)}
					</div>
				)}
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						disabled={busy}
						onClick={() => invite && void pair(invite)}
					>
						{busy ? (
							<>
								<Spinner />
								{t('contacts.add.connecting')}
							</>
						) : (
							t(failed ? 'externalLink.tryAgain' : 'externalLink.pair')
						)}
					</Button>
					{/* In a browser, the installed app may be the one meant to pair. */}
					{IS_WEB && invite && (
						<Button
							size="lg"
							variant="outline"
							disabled={busy}
							render={<a href={appLink(invite) ?? invite} />}
						>
							{t('externalLink.openInApp')}
						</Button>
					)}
					<Button size="lg" variant="ghost" disabled={busy} onClick={close}>
						{t('sendScreen.cancel')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
	return (
		<Acknowledge.Provider value={acknowledge}>
			{children}
			{pairing}
		</Acknowledge.Provider>
	)
}
