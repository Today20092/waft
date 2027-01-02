import { Swap } from '@/components/motion/swap'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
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
	/** Declined, and the sender is told in a few seconds unless undone. */
	declined?: boolean
}

/** "Always save {name}'s files here", offered once a folder is picked for this receive. */
export interface AlwaysSaveHere {
	checked: boolean
	onChange: (checked: boolean) => void
}

/** The sheet's title for `request`. */
function useRequestTitle(request: IncomingRequest | null) {
	const { t } = useTranslation()
	const name = request?.sender.name ?? ''
	if (request?.declined)
		return request.insteadOf
			? t('incomingRequest.left', { device: request.insteadOf })
			: t('incomingRequest.declined')
	if (request?.insteadOf)
		return t('incomingRequest.insteadOf', { device: request.insteadOf })
	if (request?.dropFolder)
		return t('incomingRequest.dropFolderTitle', {
			name,
			folder: request.dropFolder,
		})
	return t('incomingRequest.title', { name })
}

/**
 * A declined offer's few seconds before the sender is told: what was
 * declined, said aloud, and Undo, which takes focus so it is one key away.
 */
export function DeclinedOffer({
	request,
	onUndo,
}: {
	request: IncomingRequest
	onUndo: () => void
}) {
	const { t } = useTranslation()
	return (
		<div className="flex flex-col gap-3">
			<p role="status" className="m-0 text-muted-foreground text-sm">
				{/* Left for the device it's for: its holder keeps it, the sender isn't told. */}
				{request.insteadOf
					? t('incomingRequest.leftNote', { device: request.insteadOf })
					: t('incomingRequest.declinedNote', {
							name: request.sender.name,
							title: request.title,
						})}
			</p>
			<Button
				size="lg"
				className="rounded-full"
				autoFocus
				data-tap
				onClick={onUndo}
			>
				{t('incomingRequest.undo')}
			</Button>
		</div>
	)
}

/** Who is sending what, and where it will land. */
export function IncomingRequestDetails({
	request,
	onChooseFolder,
	alwaysSaveHere,
}: {
	request: IncomingRequest
	/** Pick another folder for this receive. */
	onChooseFolder?: () => void
	alwaysSaveHere?: AlwaysSaveHere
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
			{alwaysSaveHere && (
				// biome-ignore lint/a11y/noLabelWithoutControl: Checkbox renders the control inside
				<label className="flex min-h-11 cursor-pointer items-center gap-3 text-sm">
					<Checkbox
						checked={alwaysSaveHere.checked}
						onCheckedChange={(on) => alwaysSaveHere.onChange(on === true)}
					/>
					{t('incomingRequest.alwaysSaveHere', { name: request.sender.name })}
				</label>
			)}
		</div>
	)
}

/**
 * Accept prompt for a paired, not-auto-accepted sender, drawn as a sheet.
 * Dismissing it puts the question off; only Decline declines.
 */
export function IncomingRequestSheet({
	request,
	more = 0,
	onRespond,
	onLater,
	onUndo,
	onChooseFolder,
	alwaysSaveHere,
}: {
	request: IncomingRequest | null
	/** Other offers waiting after this one. */
	more?: number
	/** Declining a declined offer tells the sender now. */
	onRespond: (accepted: boolean) => void
	/** Closed without an answer. */
	onLater: () => void
	onUndo: () => void
	onChooseFolder?: () => void
	alwaysSaveHere?: AlwaysSaveHere
}) {
	const { t } = useTranslation()
	const invite = request
	const respond = onRespond
	const title = useRequestTitle(request)

	return (
		<Drawer
			question
			open={invite != null}
			onOpenChange={(open) => {
				if (open) return
				if (invite?.declined) respond(false)
				else onLater()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						<Swap on={!!invite?.declined}>{title}</Swap>
					</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel>
					{invite?.declined ? (
						<DeclinedOffer request={invite} onUndo={onUndo} />
					) : (
						invite && (
							<>
								<IncomingRequestDetails
									request={invite}
									onChooseFolder={onChooseFolder}
									alwaysSaveHere={alwaysSaveHere}
								/>
								{/* Always there, so another offer coming in moves nothing. */}
								<p className="m-0 mt-2 min-h-5 text-muted-foreground text-sm">
									{more > 0 && t('incomingRequest.more', { count: more })}
								</p>
							</>
						)
					)}
				</DrawerPanel>
				{!invite?.declined && (
					<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
						<Button
							size="lg"
							variant="secondary"
							data-tap
							onClick={() => respond(false)}
						>
							{invite?.insteadOf
								? t('incomingRequest.leaveIt')
								: t('receiver.declineInvite')}
						</Button>
						<Button size="lg" data-tap onClick={() => respond(true)}>
							{invite?.insteadOf
								? t('incomingRequest.takeHere')
								: t('receiver.acceptInvite')}
						</Button>
					</DrawerFooter>
				)}
			</DrawerPopup>
		</Drawer>
	)
}
