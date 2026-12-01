import { ProgressCircle } from '@/components/charts/progress-circle'
import { Button } from '@/components/ui/button'
import { type Contact, ContactFace } from './ContactFace'

/** A send that already started from outside the app; a short window to take it back. */
export function UndoSend({
	contact,
	what,
	secondsLeft,
	onUndo,
}: {
	contact: Contact
	what: string
	secondsLeft: number
	onUndo?: () => void
}) {
	return (
		<div
			role="status"
			className="flex items-center gap-3 rounded-full bg-foreground py-2 pr-2 pl-2 text-background shadow-lg"
		>
			<ContactFace contact={contact} size={36} showLabel={false} />
			<span className="min-w-0 flex-1 truncate text-sm">
				Sending {what} to <span className="font-semibold">{contact.name}</span>
			</span>
			<ProgressCircle
				value={(secondsLeft / 5) * 100}
				size={28}
				strokeWidth={3}
				color="var(--background)"
			>
				<span className="text-[10px]">{secondsLeft}</span>
			</ProgressCircle>
			<Button
				size="sm"
				variant="outline"
				onClick={onUndo}
				className="rounded-full border-transparent bg-background text-foreground"
			>
				Undo
			</Button>
		</div>
	)
}
