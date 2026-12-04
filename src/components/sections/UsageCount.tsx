import { useEffect, useState } from 'react'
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
import { useTranslation } from '@/i18n'
import { PRIVACY_URL } from '@/lib/feedback'
import { formatFileSize } from '@/lib/format'
import { IS_ANDROID, IS_IOS, IS_TAURI, IS_WINDOWS } from '@/lib/platform'
import { version } from '../../../package.json'

/** What the shell sends as `platform` (Rust's `std::env::consts::OS`). */
function platform(): string {
	if (IS_ANDROID) return 'android'
	if (IS_WINDOWS) return 'windows'
	if (IS_IOS) return 'ios'
	return /Macintosh/.test(navigator.userAgent) ? 'macos' : 'linux'
}

const PLATFORM_NAMES: Record<string, string> = {
	android: 'Android',
	windows: 'Windows',
	macos: 'macOS',
	linux: 'Linux',
}

/** "See what's sent": the next anonymous count in plain words, and its exact JSON. */
export function UsageSheet({
	open,
	onClose,
}: {
	open: boolean
	onClose: () => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [report, setReport] = useState<UsageReport | null>(null)

	useEffect(() => {
		if (!open) return
		let current = true
		client.usagePreview().then(
			(found) => current && setReport(found),
			() => {}
		)
		return () => {
			current = false
		}
	}, [client, open])

	const os = platform()
	const ways = report
		? (
				[
					[report.direct, 'usage.direct'],
					[report.relay, 'usage.relay'],
					[report.localsend, 'usage.localsend'],
					[report.wormhole, 'usage.wormhole'],
				] as const
			)
				.filter(([count]) => count > 0)
				.map(([count, key]) => t(key, { count }))
				.join(', ')
		: ''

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

/**
 * Asks once, after the first completed transfer, whether to send the
 * anonymous daily count. The app only: the web build never sends it.
 */
export function UsageConsent() {
	const { t } = useTranslation()
	const client = useClient()
	const { data: settings } = useSettings()
	const { data: history } = useHistory()
	const [later, setLater] = useState(false)
	const [seeing, setSeeing] = useState(false)

	const ask =
		IS_TAURI &&
		!later &&
		settings?.usageCounts === null &&
		!!history?.some((entry) => entry.outcome.kind === 'completed')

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
					<DrawerPanel>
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
							{t('usage.allow')}
						</Button>
					</DrawerFooter>
				</DrawerPopup>
			</Drawer>
			<UsageSheet open={seeing} onClose={() => setSeeing(false)} />
		</>
	)
}
