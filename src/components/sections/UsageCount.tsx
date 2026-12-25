import { useEffect, useState } from 'react'
import { useLocation } from 'react-router-dom'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	type UsageReport,
	useClient,
	useHistory,
	useSettings,
} from '@/core'
import { type MessageKey, useTranslation } from '@/i18n'
import { PRIVACY_URL } from '@/lib/feedback'
import { formatFileSize } from '@/lib/format'
import { IS_ANDROID, IS_IOS, IS_TAURI, IS_WINDOWS } from '@/lib/platform'
import { version } from '../../../package.json'

// Typed by key, so a platform without a name fails to compile (#490).
const PLATFORM_NAMES = {
	android: 'Android',
	windows: 'Windows',
	macos: 'macOS',
	ios: 'iOS',
	linux: 'Linux',
} as const

/** What the shell sends as `platform` (Rust's `std::env::consts::OS`). */
function platform(): keyof typeof PLATFORM_NAMES {
	if (IS_ANDROID) return 'android'
	if (IS_WINDOWS) return 'windows'
	if (IS_IOS) return 'ios'
	return /Macintosh/.test(navigator.userAgent) ? 'macos' : 'linux'
}

/** The next daily report, fetched while `active`: the ask and the sheet both read it. */
function useUsageReport(active: boolean): UsageReport | null {
	const client = useClient()
	const [report, setReport] = useState<UsageReport | null>(null)
	useEffect(() => {
		if (!active) return
		let current = true
		client.usagePreview().then(
			(found) => current && setReport(found),
			() => {}
		)
		return () => {
			current = false
		}
	}, [client, active])
	return report
}

/** "See exactly what's sent": the next anonymous report in plain words, and its exact JSON. */
export function UsageSheet({
	open,
	onClose,
}: {
	open: boolean
	onClose: () => void
}) {
	const { t } = useTranslation()
	const report = useUsageReport(open)

	const os = platform()
	const list = (counts: [number, MessageKey][]) =>
		counts
			.filter(([count]) => count > 0)
			.map(([count, key]) => t(key, { count }))
			.join(', ')
	const ways =
		report &&
		list([
			[report.direct, 'usage.direct'],
			[report.relay, 'usage.relay'],
			[report.localsend, 'usage.localsend'],
			[report.wormhole, 'usage.wormhole'],
			[report.held, 'usage.held'],
		])
	const trouble =
		report &&
		list([
			[report.declined, 'usage.declined'],
			[report.failed_network, 'usage.failedNetwork'],
			[report.held_unreachable, 'usage.heldUnreachable'],
			[report.stale, 'usage.stale'],
		])
	const waited =
		report &&
		list([
			[report.delivered_1m, 'usage.delivered1m'],
			[report.delivered_1h, 'usage.delivered1h'],
			[report.delivered_24h, 'usage.delivered24h'],
			[report.delivered_7d, 'usage.delivered7d'],
			[report.undelivered, 'usage.undelivered'],
			[report.via_holder, 'usage.viaHolder'],
		])

	return (
		<Drawer
			open={open}
			onOpenChange={(isOpen) => {
				if (!isOpen) onClose()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('usage.sheetTitle')}</DrawerTitle>
					<DrawerDescription>{t('usage.sheetDescription')}</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					{report && (
						<>
							<ul className="divide-y divide-border/60 rounded-3xl bg-muted/60 text-sm">
								<Row
									label={t('usage.device')}
									value={`${PLATFORM_NAMES[os]} · Waft ${version}`}
								/>
								<Row
									label={t('usage.transfers')}
									value={t('usage.transfersValue', {
										ok: report.ok,
										failed: report.failed,
									})}
								/>
								<Row
									label={t('usage.connected')}
									value={ways || t('usage.none')}
								/>
								{trouble && <Row label={t('usage.trouble')} value={trouble} />}
								{waited && <Row label={t('usage.waited')} value={waited} />}
								<Row
									label={t('usage.data')}
									value={t('usage.about', {
										size: formatFileSize(
											report.bytes_direct + report.bytes_relay
										),
									})}
								/>
							</ul>
							<p className="text-sm">{t('usage.anonymous')}</p>
							<details className="text-sm">
								<summary className="cursor-pointer font-medium">
									{t('usage.exact')}
								</summary>
								<pre className="wrap-anywhere mt-2 whitespace-pre-wrap rounded-2xl bg-muted/60 p-4 font-mono text-xs">
									{JSON.stringify(
										{ platform: os, version, ...report },
										null,
										2
									)}
								</pre>
							</details>
						</>
					)}
					<a
						href={PRIVACY_URL}
						target="_blank"
						rel="noopener noreferrer"
						className="self-start text-muted-foreground text-sm underline underline-offset-4 hover:text-foreground"
					>
						{t('usage.privacy')}
					</a>
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" variant="secondary" onClick={onClose}>
						{t('feedback.done')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

function Row({ label, value }: { label: string; value: string }) {
	return (
		<li className="flex flex-col gap-0.5 px-4 py-3">
			<span className="text-muted-foreground text-xs">{label}</span>
			<span className="font-medium">{value}</span>
		</li>
	)
}

/** Which launch saw the first completed transfer; the ask waits for a later one. */
const FIRST_SEND_KEY = 'waft.usage.firstSendLaunch'
/** This app start: the page's load time, which a relaunch changes. */
const launch = () => String(performance.timeOrigin)

function firstSendLaunch(): string | null {
	try {
		return localStorage.getItem(FIRST_SEND_KEY)
	} catch {
		return null
	}
}

function rememberFirstSend() {
	try {
		if (!localStorage.getItem(FIRST_SEND_KEY))
			localStorage.setItem(FIRST_SEND_KEY, launch())
	} catch {
		// Storage refused: no ask, which is the safe side of consent.
	}
}

/**
 * Asks once whether to send the anonymous daily report: on the home screen,
 * at the launch after the first completed transfer, never over its result.
 * The app only: the web build never sends it.
 */
export function UsageConsent() {
	const { t } = useTranslation()
	const client = useClient()
	const { data: settings } = useSettings()
	const { data: history } = useHistory()
	const home = useLocation().pathname === '/'
	const [later, setLater] = useState(false)
	const [seeing, setSeeing] = useState(false)

	const unanswered = IS_TAURI && settings?.usageCounts === null
	const sent = !!history?.some((entry) => entry.outcome.kind === 'completed')
	useEffect(() => {
		if (unanswered && sent) rememberFirstSend()
	}, [unanswered, sent])
	const first = firstSendLaunch()
	const ask =
		unanswered && sent && home && !later && first !== null && first !== launch()
	const report = useUsageReport(ask)

	const answer = (allow: boolean) => {
		setLater(true)
		void client.patchSettings({ usageCounts: allow }).catch((e) =>
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(e),
				type: 'error',
			})
		)
	}

	return (
		<>
			<Drawer
				open={ask && !seeing}
				onOpenChange={(open) => {
					// Swiped away unanswered: ask again next launch.
					if (!open) setLater(true)
				}}
			>
				<DrawerPopup showBar>
					<DrawerHeader>
						<DrawerTitle>{t('usage.askTitle')}</DrawerTitle>
						<DrawerDescription>{t('usage.askBody')}</DrawerDescription>
					</DrawerHeader>
					<DrawerPanel className="flex flex-col items-start gap-3">
						{report && (
							<p className="text-muted-foreground text-sm">
								{t('usage.today', { ok: report.ok, failed: report.failed })}
							</p>
						)}
						<Button
							variant="link"
							className="h-auto p-0"
							onClick={() => setSeeing(true)}
						>
							{t('usage.seeWhat')}
						</Button>
					</DrawerPanel>
					<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
						<Button size="lg" variant="secondary" onClick={() => answer(false)}>
							{t('usage.noThanks')}
						</Button>
						<Button size="lg" onClick={() => answer(true)}>
							{t('usage.share')}
						</Button>
					</DrawerFooter>
				</DrawerPopup>
			</Drawer>
			<UsageSheet open={seeing} onClose={() => setSeeing(false)} />
		</>
	)
}
