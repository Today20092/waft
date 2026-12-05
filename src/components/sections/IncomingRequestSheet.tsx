import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'
import { formatFileSize } from '@/lib/format'
import { type Contact, ContactFace } from './ContactFace'

/** Someone paired wants to send files; shown until accepted or declined. */
export interface IncomingRequest {
	sender: Contact
	/** The sender isn't a contact, so its name is only what it claims. */
	unverified?: boolean
	/** What's coming, by name: "Trip" for a folder, "a.jpg + 2" for several. */
	title: string
	totalSize: number
	/** Where accepted files will be saved, as shown to the user. */
	savesTo: string
	/** Held for another of my devices, by name: "Take it here instead?" */
	insteadOf?: string
}

/**
 * Accept prompt for a paired, not-auto-accepted sender, drawn as a sheet.
 * Dismissing it declines.
 */
export function IncomingRequestSheet({
	request,
	onRespond,
}: {
	request: IncomingRequest | null
	onRespond: (accepted: boolean) => void
}) {
	const { t } = useTranslation()
	const invite = request
	const senderName = request?.sender.name ?? ''
	const respond = onRespond

	return (
		<Drawer
			open={invite != null}
			onOpenChange={(open) => {
				if (!open) respond(false)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						{invite?.insteadOf
							? t('incomingRequest.insteadOf', { device: invite.insteadOf })
							: t('incomingRequest.title', { name: senderName })}
					</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel>
					{invite && (
						<div className="flex items-center gap-3">
							<ContactFace
								contact={invite.sender}
								size={56}
								showLabel={false}
							/>
							<div className="text-sm">
								<div className="break-all font-medium">{invite.title}</div>
								<div className="text-muted-foreground">
									{invite.totalSize > 0 &&
										`${formatFileSize(invite.totalSize)} · `}
									{t('incomingRequest.savesTo', { path: invite.savesTo })}
								</div>
								{invite.unverified && (
									<div className="mt-1 text-warning-foreground">
										{t('incomingRequest.unverified')}
									</div>
								)}
							</div>
						</div>
					)}
				</DrawerPanel>
				<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
					<Button size="lg" variant="secondary" onClick={() => respond(false)}>
						{invite?.insteadOf
							? t('incomingRequest.leaveIt')
							: t('receiver.declineInvite')}
					</Button>
					<Button size="lg" onClick={() => respond(true)}>
						{invite?.insteadOf
							? t('incomingRequest.takeHere')
							: t('receiver.acceptInvite')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
