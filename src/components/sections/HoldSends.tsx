import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	useClient,
	useContacts,
	useHolding,
	useSettings,
} from '@/core'
import { useOpenAtLogin } from '@/hooks/useOpenAtLogin'
import { useTranslation } from '@/i18n'
import { markAnswered, wasAnswered } from '@/lib/answered'
import { holdingSummary, toGb } from './HoldingSettings'
import { StatusNotice } from './StatusNotice'

/**
 * This desktop's holding at a glance, one click from its settings. Nothing
 * where holding is unavailable (phones, tablets, the browser). With `offer`,
 * the same spot first asks once to turn it on, when a device of mine is linked
 * and none of my desktops holds (#570).
 */
export function HoldSends({ offer = false }: { offer?: boolean }) {
	const { t } = useTranslation()
	const client = useClient()
	const navigate = useNavigate()
	const holding = useHolding()
	const settings = useSettings().data
	const mine = (useContacts().data ?? []).filter(
		(c) => c.kind === 'myDevice' && !c.blocked
	)
	const login = useOpenAtLogin()
	const [answered, setAnswered] = useState(false)
	// The card's button goes away with it: focus moves to the row it became.
	const [focusRow, setFocusRow] = useState(false)

	if (!settings || !holding?.available) return null
	const holds = settings.holdForMyDevices || settings.holdForContacts

	const answer = () => {
		markAnswered(client, 'askedToHold')
		setFocusRow(true)
		setAnswered(true)
	}
	if (
		offer &&
		!answered &&
		!wasAnswered('askedToHold', settings) &&
		!holds &&
		!holding.folderMissing &&
		mine.length > 0 &&
		!mine.some((c) => c.holds)
	)
		return (
			<StatusNotice tone="info" title={t('holding.offerTitle')}>
				<div className="flex flex-col gap-2">
					{t('holding.offerBody', { limit: toGb(settings.holdLimitBytes) })}
					<div className="flex gap-2">
						<Button
							size="sm"
							onClick={() =>
								client
									.patchSettings({ holdForMyDevices: true })
									.then(answer, (error: unknown) =>
										toastManager.add({
											title: t('contacts.failed'),
											description: errorMessage(error),
											type: 'error',
										})
									)
							}
						>
							{t('holding.title')}
						</Button>
						<Button size="sm" variant="ghost" onClick={answer}>
							{t('setup.later')}
						</Button>
					</div>
				</div>
			</StatusNotice>
		)

	return (
		<section
			aria-labelledby="holding-title"
			className="flex flex-col divide-y divide-border/60 rounded-3xl bg-muted/60 px-4"
		>
			<div className="flex items-center justify-between gap-3 py-3.5">
				<div className="min-w-0">
					<h2 id="holding-title" className="m-0 font-normal text-sm">
						{t('holding.title')}
					</h2>
					<p className="m-0 text-muted-foreground text-xs">
						{holdingSummary(holding, settings, t)}
					</p>
					{settings.holdTurnedOnBy && (
						<p className="m-0 text-muted-foreground text-xs">
							{t('holding.turnedOnBy', { name: settings.holdTurnedOnBy })}
						</p>
					)}
				</div>
				<Button
					size="sm"
					variant="outline"
					className="rounded-full"
					autoFocus={focusRow}
					aria-label={t('holding.manageLabel')}
					onClick={() => navigate('/settings/holding')}
				>
					{t('holding.manage')}
				</Button>
			</div>
			{holds && login.on === false && (
				<div className="flex items-center justify-between gap-3 py-3.5">
					<p className="m-0 min-w-0 text-muted-foreground text-xs">
						{t('holding.needsOpen')}
					</p>
					<Button
						size="sm"
						variant="outline"
						className="rounded-full"
						onClick={() => login.set(true)}
					>
						{t('settingsScreen.openAtLogin')}
					</Button>
				</div>
			)}
		</section>
	)
}
