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
import { useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { sendFeedback } from '@/lib/feedback'
import { asDiagnostics, useDiagnostics } from './FeedbackSheet'

/**
 * After a crash: asks once, on launch, whether to send the crash note, showing
 * exactly what would go. Nothing is sent without the tap.
 */
export function CrashPrompt() {
	const { t } = useTranslation()
	const client = useClient()
	const [note, setNote] = useState<string | null>(null)
	const [status, setStatus] = useState<'idle' | 'sending' | 'failed'>('idle')
	const items = useDiagnostics(note != null)

	useEffect(() => {
		client.pendingCrash().then(setNote, () => {})
	}, [client])

	const dismiss = () => {
		setNote(null)
		void client.dismissCrash().catch(() => {})
	}
	const send = async () => {
		if (!note) return
		setStatus('sending')
		const result = await sendFeedback({
			kind: 'crash',
			source: 'app',
			message: note.slice(0, 20000),
			diagnostics: asDiagnostics(items),
		})
		if (result === 'sent') dismiss()
		else setStatus('failed')
	}

	return (
		<Drawer
			open={note != null}
			onOpenChange={(open) => {
				if (!open) dismiss()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('crash.title')}</DrawerTitle>
					<DrawerDescription>{t('crash.description')}</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-3">
					<pre className="wrap-anywhere whitespace-pre-wrap rounded-2xl bg-muted/60 p-4 font-mono text-xs">
						{note}
						{items.map((item) => `\n${item.label}: ${item.text}`).join('')}
					</pre>
					<p
						role="status"
						className="text-destructive-foreground text-sm empty:hidden"
					>
						{status === 'failed' ? t('feedback.failed') : ''}
					</p>
				</DrawerPanel>
				<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
					<Button size="lg" variant="secondary" onClick={dismiss}>
						{t('crash.dontSend')}
					</Button>
					<Button
						size="lg"
						disabled={status === 'sending'}
						onClick={() => void send()}
					>
						{t(status === 'sending' ? 'feedback.sending' : 'crash.send')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
