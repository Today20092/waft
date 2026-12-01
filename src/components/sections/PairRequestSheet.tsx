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
import { useTranslation } from '@/i18n'
import { CodeCompare } from './CodeCompare'
import { type Contact, ContactFace } from './ContactFace'

/** Someone asks to pair with this device. */
export interface PairRequest {
	who: Contact
	/** Device type, e.g. "Android phone". */
	deviceLabel?: string
	/** The short code both screens show; absent when it can't be computed. */
	code?: string
	/** They redeemed this device's invite link, so there is no code to compare. */
	viaLink?: boolean
}

/**
 * Receiver side of a pair request: who wants to add you, the code to compare,
 * Accept/Decline. Dismissing declines.
 */
// TODO(waft): mount from a pair-request event once Contacts emits one.
export function PairRequestSheet({
	request,
	onRespond,
}: {
	request: PairRequest | null
	onRespond: (accepted: boolean) => void
}) {
	const { t } = useTranslation()
	const respond = (accepted: boolean) => request && onRespond(accepted)

	const byLink = !!request?.viaLink
	const name = request?.who.name ?? ''
	const code = request?.code
	const typeLabel = request?.deviceLabel ?? ''

	return (
		<Drawer
			open={request != null}
			onOpenChange={(open) => {
				if (!open) respond(false)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('contacts.request.title')}</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					{request && (
						<>
							<div className="flex flex-col items-center gap-2 text-center">
								<ContactFace
									contact={request.who}
									size={80}
									showLabel={false}
								/>
								<div className="font-semibold">
									{t('contacts.request.wantsToAdd', { name })}
								</div>
								{typeLabel && (
									<div className="text-muted-foreground text-sm">
										{typeLabel}
									</div>
								)}
							</div>
							{byLink ? (
								<p className="text-center text-muted-foreground text-sm">
									{t('contacts.request.viaLink', { name })}
								</p>
							) : code ? (
								<CodeCompare
									code={code}
									hint={t('contacts.request.codeHint', {
										name,
									})}
								/>
							) : (
								<p className="text-destructive-foreground text-sm">
									{t('receiver.nearbyInvite.fingerprintUnavailable')}
								</p>
							)}
						</>
					)}
				</DrawerPanel>
				<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
					<Button size="lg" variant="secondary" onClick={() => respond(false)}>
						{t('receiver.declineInvite')}
					</Button>
					<Button size="lg" onClick={() => respond(true)}>
						{t('receiver.acceptInvite')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

/**
 * Sender side: this device's code while the other side decides.
 */
export function VerificationSheet({
	target,
	code,
	onClose,
}: {
	/** Who this device asked to pair with; null hides the sheet. */
	target: { name: string } | null
	/** This device's short code, shown until the other side decides. */
	code?: string
	onClose: () => void
}) {
	const { t } = useTranslation()
	const clear = onClose

	return (
		<Drawer
			open={target != null}
			onOpenChange={(open) => {
				if (!open) clear()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('contacts.verify.title')}</DrawerTitle>
					<DrawerDescription>
						{t('pairing.verification.description', {
							name: target?.name ?? '',
						})}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel>
					{code ? (
						<CodeCompare
							code={code}
							hint={t('contacts.verify.codeHint', {
								name: target?.name ?? '',
							})}
						/>
					) : (
						<p className="text-destructive-foreground text-sm">
							{t('pairing.verification.unavailable', {
								name: target?.name ?? '',
							})}
						</p>
					)}
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" variant="ghost" onClick={clear}>
						{t('pairing.verification.close')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
