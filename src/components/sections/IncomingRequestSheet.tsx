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
	/** The sender's Drop folder it comes from: a yes covers its later files. */
	dropFolder?: string
}

/** The sheet's title for `request`. */
export function useRequestTitle(request: IncomingRequest | null) {
	const { t } = useTranslation()
	const name = request?.sender.name ?? ''
	if (request?.insteadOf)
		return t('incomingRequest.insteadOf', { device: request.insteadOf })
	if (request?.dropFolder)
		return t('incomingRequest.dropFolderTitle', {
			name,
			folder: request.dropFolder,
		})
	return t('incomingRequest.title', { name })
}

/** Who is sending what, and where it will land. */
export function IncomingRequestDetails({
	request,
	onChooseFolder,
}: {
	request: IncomingRequest
	/** Accept into a folder picked now (desktop). */
	onChooseFolder?: () => void
}) {
	const { t } = useTranslation()
	return (
		<div className="flex flex-col gap-3">
			<div className="flex items-center gap-3">
				<ContactFace contact={request.sender} size={56} showLabel={false} />
				<div className="text-sm">
					<div className="break-all font-medium">{request.title}</div>
					<div className="text-muted-foreground">
						{request.totalSize > 0 && `${formatFileSize(request.totalSize)} · `}
						{t('incomingRequest.savesTo', { path: request.savesTo })}
					</div>
					{request.unverified && (
						<div className="mt-1 text-warning-foreground">
							{t('incomingRequest.unverified')}
						</div>
					)}
				</div>
			</div>
			{request.dropFolder && (
				<p className="m-0 text-muted-foreground text-sm">
					{t('incomingRequest.dropFolderNote', {
						name: request.sender.name,
						folder: request.dropFolder,
					})}
				</p>
			)}
			{onChooseFolder && (
				<Button
					variant="ghost"
					size="sm"
					className="self-start rounded-full"
					onClick={onChooseFolder}
				>
					{t('incomingRequest.chooseFolder')}
				</Button>
			)}
		</div>
	)
}

/**
 * Accept prompt for a paired, not-auto-accepted sender, drawn as a sheet.
 * Dismissing it declines.
 */
export function IncomingRequestSheet({
	request,
	onRespond,
	onChooseFolder,
}: {
	request: IncomingRequest | null
	onRespond: (accepted: boolean) => void
	onChooseFolder?: () => void
}) {
	const { t } = useTranslation()
	const invite = request
	const respond = onRespond
	const title = useRequestTitle(request)

	return (
		<Drawer
			open={invite != null}
			onOpenChange={(open) => {
				if (!open) respond(false)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{title}</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel>
					{invite && (
						<IncomingRequestDetails
							request={invite}
							onChooseFolder={onChooseFolder}
						/>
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
