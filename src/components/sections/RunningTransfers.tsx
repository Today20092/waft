import { AnimatePresence, motion, useIsPresent } from 'motion/react'
import type { ReactNode } from 'react'
import type { Contact } from '@/components/sections/ContactFace'
import { RecipientProgress } from '@/components/sections/RecipientProgress'
import { ShareCode, ShareLink } from '@/components/sections/ShareLink'
import { TransferSheet } from '@/components/sections/TransferSheet'
import { Button } from '@/components/ui/button'
import { DrawerPanel } from '@/components/ui/drawer'
import type { Recipient, TransferView } from '@/core'
import { useShare } from '@/hooks/useShare'
import { useTranslation } from '@/i18n'
import { itemsTitle, percent, runningStage } from '@/lib/format'

/** What a running transfer carries, or that it is still connecting. */
const useTitle = () => {
	const { t } = useTranslation()
	return (v: TransferView) =>
		v.items.length ? itemsTitle(v.items) : t('receiver.connectingToSender')
}

/** Transfers under way, each with its progress; a row opens its details. */
export function RunningTransfers({
	transfers,
	whoOf,
	hintOf = (v) => runningStage(v).status,
	onOpen,
	onCancel,
}: {
	transfers: TransferView[]
	whoOf: (transfer: TransferView) => Contact
	/** The line under each one. */
	hintOf?: (transfer: TransferView) => string | undefined
	onOpen: (transfer: TransferView) => void
	onCancel: (transfer: TransferView) => void
}) {
	const { t } = useTranslation()
	const titleOf = useTitle()
	const rows = transfers.map((v) => {
		const { stage } = runningStage(v)
		return (
			<Row key={v.id}>
				{/* Over the row, so it stays one tap target; Cancel sits above it. */}
				<button
					type="button"
					onClick={() => onOpen(v)}
					aria-label={`${titleOf(v)}, ${whoOf(v).name}`}
					className="absolute inset-0 z-10 rounded-3xl focus-visible:outline-2 focus-visible:outline-ring"
				/>
				<div className="min-w-0 grow basis-56">
					<RecipientProgress
						recipients={[
							{
								id: v.id,
								contact: whoOf(v),
								value: stage === 'finishing' ? 100 : percent(v.done, v.total),
								stage,
								status: titleOf(v),
								// Its own line: the row is narrow, and the name would cut it off.
								hint: hintOf(v) ?? '',
							},
						]}
					/>
				</div>
				<Button
					size="sm"
					variant="ghost"
					className="relative z-20 ms-auto aria-disabled:opacity-64"
					aria-label={t('history.cancelItem', { title: titleOf(v) })}
					// Not `disabled`, which would drop keyboard focus.
					aria-disabled={v.cancelling}
					onClick={() => !v.cancelling && onCancel(v)}
				>
					{t('sendScreen.cancel')}
				</Button>
			</Row>
		)
	})
	return <AnimatePresence initial={false}>{rows}</AnimatePresence>
}

/**
 * One running transfer. When it ends it fades out as its History row arrives,
 * where it used to vanish. While it fades it is only a picture of what was:
 * nothing presses it, and a screen reader doesn't hear the transfer twice.
 */
function Row({ children }: { children: ReactNode }) {
	const leaving = !useIsPresent()
	return (
		<motion.div
			exit={{ opacity: 0, scale: 0.96 }}
			className="relative flex flex-wrap items-center gap-2 rounded-3xl bg-muted/60 p-3 has-[>button:hover]:bg-muted"
			// React 18 has no `inert` prop; as a plain attribute it still reaches the element.
			{...(leaving && { inert: '' })}
		>
			{children}
		</motion.div>
	)
}

/** The sheet of one running transfer: each recipient, and the link or code
 * it still waits on. */
export function RunningDetails({
	transfer: v,
	who,
	results,
	onCancel,
	onClose,
}: {
	transfer: TransferView
	who: (to: Recipient[]) => Contact
	/** One line per recipient, when there are several. */
	results?: ReactNode
	onCancel: () => void
	onClose: () => void
}) {
	const { t } = useTranslation()
	const share = useShare()
	const title = useTitle()(v)
	const { link, wormholeCode } = v
	const name = who(v.recipients).name
	return (
		<TransferSheet
			title={t(
				v.direction === 'receive' ? 'history.receiving' : 'history.sending',
				{ name }
			)}
			who={who(v.recipients)}
			item={title}
			value={percent(v.done, v.total)}
			line={[`${percent(v.done, v.total)}%`, runningStage(v).status]
				.filter(Boolean)
				.join(' · ')}
			actions={
				<>
					<Button
						size="lg"
						variant="ghost"
						className="aria-disabled:opacity-64"
						aria-disabled={v.cancelling}
						onClick={() => !v.cancelling && onCancel()}
					>
						{t('history.stop')}
					</Button>
					{/* It carries on by itself, so leaving it is the main thing to do. */}
					<Button size="lg" variant="secondary" onClick={onClose}>
						{t('history.hide')}
					</Button>
				</>
			}
		>
			{(link || wormholeCode) && (
				<DrawerPanel>
					{link ? (
						<ShareLink
							url={link}
							onShare={share ? () => share(link) : undefined}
							expiresAtMs={v.linkExpiresAtMs ?? undefined}
							note={t('sendScreen.linkNote')}
						/>
					) : (
						wormholeCode && <ShareCode code={wormholeCode} />
					)}
				</DrawerPanel>
			)}
			{results}
		</TransferSheet>
	)
}
