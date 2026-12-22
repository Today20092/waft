import { Button } from '@/components/ui/button'
import { SteadyLabel } from '@/components/ui/steady-label'
import type { UpdateInfo } from '@/core'
import { useTranslation } from '@/i18n'
import { IS_ANDROID, IS_TAURI, openInBrowser } from '@/lib/platform'
import { cn } from '@/lib/utils'
import { installsByItself, updateActionKey } from './UpdateNotice'

export type UpdateCheck = 'idle' | 'checking' | 'done' | 'failed'

/**
 * This version, and everything an update goes through: checking, available,
 * downloading, ready, failed. One status line and one button that keep their
 * place and size, so nothing moves under the person's finger; only a failure,
 * which has a reason to give, takes more room.
 */
export function VersionRow({
	version,
	update,
	automatic,
	check,
	installing,
	offered,
	onCheck,
	onApply,
	android = IS_ANDROID,
}: {
	version: string
	update: UpdateInfo | null
	/** The setting: install updates by themselves. */
	automatic: boolean
	check: UpdateCheck
	/** An install asked for here hasn't ended yet. */
	installing: boolean
	/** Whether this install can look for updates at all. */
	offered: boolean
	onCheck: () => void
	/** Applies the update, or tries a failed one again. */
	onApply: () => void
	android?: boolean
}) {
	const { t } = useTranslation()
	const next = update?.available ? update : null
	const state = next?.state
	const failed = state?.kind === 'failed' ? state : null
	const downloading = state?.kind === 'downloading' ? state : null
	const quiet = !!next && !!state && installsByItself(next, automatic)

	// Android: busy only while downloading. Once Android's installer has the
	// APK, a tap starts again, in case its confirm screen was left unanswered.
	const busy = next
		? !!downloading || (!android && !failed && installing)
		: check === 'checking'

	const status = failed
		? t('settingsScreen.updateCouldNot', { version: next?.version ?? '' })
		: downloading
			? t('settingsScreen.updateDownloading', { version: next?.version ?? '' })
			: next && busy
				? t('settingsScreen.updating')
				: next && quiet
					? t('settingsScreen.updateReady', { version: next.version })
					: next
						? t('settingsScreen.updateAvailable', { version: next.version })
						: check === 'checking'
							? t('settingsScreen.checking')
							: check === 'failed'
								? t('settingsScreen.checkFailed')
								: update
									? t(
											check === 'done'
												? 'settingsScreen.upToDateNow'
												: 'settingsScreen.upToDate'
										)
									: ''

	const action = failed
		? t('settingsScreen.updateTryAgain')
		: next
			? t(
					quiet
						? 'settingsScreen.updateRestartNow'
						: updateActionKey(next, android)
				)
			: t('settingsScreen.checkNow')
	const labels = [
		t('settingsScreen.checkNow'),
		t('settingsScreen.updateTryAgain'),
		...(android
			? [t('settingsScreen.updateInstall')]
			: [
					t('settingsScreen.updateRestart'),
					t('settingsScreen.updateRestartNow'),
				]),
		t('settingsScreen.updateDownload'),
	]

	return (
		<div className="flex items-center justify-between gap-3 px-4 py-3.5">
			<div className="min-w-0 flex-1">
				<span className="block font-medium text-sm">
					{t('settingsScreen.version', { version })}
				</span>
				{/* In the app it keeps its line while empty: the first check answers a moment later. */}
				<div
					className={cn(
						'text-muted-foreground text-xs tabular-nums',
						(offered || IS_TAURI) && 'min-h-4',
						// The narrowest phones and windows wrap some of these: room for two lines.
						offered && (android ? 'max-[24rem]:min-h-8' : 'max-[30rem]:min-h-8')
					)}
				>
					<div role="status" className="inline">
						{status}
						{failed && <span className="block">{failed.reason}</span>}
					</div>
					{/* Outside the status, so a screen reader isn't told every percent. */}
					{typeof downloading?.percent === 'number' && (
						<span> {downloading.percent}%</span>
					)}
				</div>
				{failed && next?.downloadUrl && (
					<Button
						size="xs"
						variant="link"
						className="-ms-2 text-muted-foreground"
						onClick={() => void openInBrowser(next.downloadUrl ?? '')}
					>
						{t('settingsScreen.updateFromGithub')}
					</Button>
				)}
			</div>
			{(offered || next) && (
				<Button
					size="sm"
					variant={next && !failed && !quiet ? 'default' : 'outline'}
					loading={busy}
					onClick={next ? onApply : onCheck}
				>
					<SteadyLabel reserve={labels}>{action}</SteadyLabel>
				</Button>
			)}
		</div>
	)
}
