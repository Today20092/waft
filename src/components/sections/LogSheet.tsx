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
import { ScrollArea } from '@/components/ui/scroll-area'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { IS_ANDROID } from '@/lib/platform'
import { CopyButton } from './CopyButton'

/**
 * "Share log": shows the recent log, which the shell has already redacted, and
 * hands over exactly that text: to Android's share sheet, or copied elsewhere.
 */
export function LogSheet({
	open,
	onClose,
}: {
	open: boolean
	onClose: () => void
}) {
	const { t } = useTranslation()
	return (
		<Drawer
			open={open}
			onOpenChange={(isOpen) => {
				if (!isOpen) onClose()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('shareLog.title')}</DrawerTitle>
					<DrawerDescription>{t('shareLog.description')}</DrawerDescription>
				</DrawerHeader>
				{open && <Log onClose={onClose} />}
			</DrawerPopup>
		</Drawer>
	)
}

function Log({ onClose }: { onClose: () => void }) {
	const { t } = useTranslation()
	const client = useClient()
	const [log, setLog] = useState<string | null>(null)
	const [unreadable, setUnreadable] = useState(false)

	useEffect(() => {
		let current = true
		client.recentLog().then(
			(text) => current && setLog(text),
			() => current && setUnreadable(true)
		)
		return () => {
			current = false
		}
	}, [client])

	const share = () => {
		if (log === null) return
		client.shareText(log).catch((e) =>
			toastManager.add({
				title: t('shareLog.notShared'),
				description: errorMessage(e),
				type: 'error',
			})
		)
	}

	return (
		<>
			<DrawerPanel scrollable={false} className="flex min-h-0 flex-col">
				<LogText log={log} problem={unreadable && t('shareLog.unreadable')} />
			</DrawerPanel>
			<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
				<Button size="lg" variant="secondary" onClick={onClose}>
					{t('shareLog.close')}
				</Button>
				{IS_ANDROID ? (
					<Button size="lg" disabled={log === null} onClick={share}>
						{t('shareLog.share')}
					</Button>
				) : (
					<CopyButton
						text={log ?? ''}
						label={t('shareLog.copy')}
						size="lg"
						variant="default"
						disabled={log === null}
					/>
				)}
			</DrawerFooter>
		</>
	)
}

/** The log as it will be shared, in a box of one height, so it fills in without a jump. */
export function LogText({
	log,
	problem,
}: {
	log: string | null
	/** Why there is no log to show. */
	problem?: string | false
}) {
	return (
		<ScrollArea
			aria-busy={log === null && !problem}
			className="h-[50dvh] rounded-2xl bg-muted/60"
		>
			{problem ? (
				<p role="alert" className="p-4 text-sm">
					{problem}
				</p>
			) : (
				<pre className="wrap-anywhere whitespace-pre-wrap p-4 font-mono text-xs">
					{log}
				</pre>
			)}
		</ScrollArea>
	)
}
