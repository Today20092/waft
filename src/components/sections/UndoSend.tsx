import { Button } from '@/components/ui/button'
import { t } from '@/i18n'
import type { Contact } from './ContactFace'

/** Picking files after a recipient starts a short countdown. */
export function UndoSend({
	contact,
	what,
	secondsLeft,
	onUndo,
	onSendNow,
}: {
	contact: Contact
	what: string
	secondsLeft: number
	onUndo?: () => void
	onSendNow?: () => void
}) {
	return (
		<div className="@container">
			<div className="flex flex-wrap items-center justify-between gap-3 rounded-3xl bg-foreground p-3 text-background shadow-lg @md:flex-nowrap @md:rounded-full @md:p-2">
				<div
					role="status"
					className="basis-full text-center text-sm @md:order-2 @md:min-w-0 @md:flex-1"
				>
					<span className="@md:block">
						{t('sendScreen.countdownTo', { what })}{' '}
					</span>
					<bdi className="font-semibold wrap-anywhere">{contact.name}</bdi>{' '}
					<span className="whitespace-nowrap tabular-nums">
						{t('sendScreen.countdownIn', { seconds: secondsLeft })}
					</span>
				</div>
				<Button
					onClick={onUndo}
					className="rounded-full bg-background text-foreground hover:bg-background/90"
				>
					{t('sendScreen.undoClear')}
				</Button>
				<Button
					variant="outline"
					onClick={onSendNow}
					className="rounded-full border-background/50 bg-transparent text-background hover:bg-background/10 hover:text-background @md:order-3"
				>
					{t('sendScreen.sendNow')}
				</Button>
			</div>
		</div>
	)
}
