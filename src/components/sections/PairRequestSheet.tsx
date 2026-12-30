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

/** A pairing that waits for this device's user. */
export interface PairRequest {
	who: Contact
	/** Device type, e.g. "Android phone". */
	deviceLabel?: string
	/** The short code both screens show; absent when it can't be computed. */
	code?: string
	/** They redeemed this device's invite link, so there is no code to compare. */
	viaLink?: boolean
	/** This device asked them, and now confirms both screens show the code. */
	outgoing?: boolean
}

/**
 * A pairing to confirm: who it is with, the code to compare, and the answer.
 * Asked by them, or by you (`outgoing`). Dismissing declines.
 */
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
	const outgoing = !!request?.outgoing
	const name = request?.who.name ?? ''
	const code = request?.code
	const typeLabel = request?.deviceLabel ?? ''

	return (
		<Drawer
			question
			open={request != null}
			onOpenChange={(open) => {
				if (!open) respond(false)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						{t(outgoing ? 'contacts.verify.title' : 'contacts.request.title')}
					</DrawerTitle>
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
									{t(
										outgoing
											? 'contacts.verify.add'
											: 'contacts.request.wantsToAdd',
										{ name }
									)}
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
						{t(outgoing ? 'cancel' : 'receiver.declineInvite')}
					</Button>
					<Button size="lg" onClick={() => respond(true)}>
						{t(outgoing ? 'contacts.verify.match' : 'receiver.acceptInvite')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

/**
 * After you confirm a Nearby pairing: the code stays up while they decide.
 */
export function VerificationSheet({
	target,
	code,
	onClose,
}: {
	/** Who this device asked to pair with; null hides the sheet. */
	target: { name: string } | null
	/** The code both screens show, until the other side decides. */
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
