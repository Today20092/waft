import { motion } from 'motion/react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { PickArt, TransferArt } from './TransferArt'

/** The whole window takes drops (useFileDrop). This panel highlights the target. */
export function DropTarget({
	compact,
	dragging,
	onFiles,
	onFolder,
	onText,
}: {
	compact?: boolean
	dragging?: boolean
	onFiles?: () => void
	onFolder?: () => void
	onText?: () => void
}) {
	const { t } = useTranslation()
	const tile = cn(
		'h-auto min-w-0 flex-col gap-1.5 whitespace-normal rounded-2xl border-0 bg-background px-1 font-semibold text-sm [overflow-wrap:anywhere] sm:h-auto',
		compact ? 'min-h-11' : 'min-h-20'
	)
	return (
		// Swells a little while files hover over it, as if ready to catch them.
		<motion.section
			aria-label={t('sendScreen.dropLabel')}
			animate={{ scale: dragging ? 1.02 : 1 }}
			transition={spring.bouncy}
			className={cn(
				'flex flex-col items-center justify-center gap-3 rounded-3xl p-3.5 text-center transition-colors',
				dragging ? 'bg-primary/10 ring-2 ring-primary' : 'bg-muted/60'
			)}
		>
			{!compact && <TransferArt direction="send" />}
			<p className="font-bold tracking-tight" aria-live="polite">
				{dragging ? (
					t('sendScreen.dropNow')
				) : (
					<>
						<span className="hidden @3xl:inline">
							{t('sendScreen.dropHint')}
						</span>
						<span className="@3xl:hidden">
							{t(compact ? 'sendScreen.dropLabel' : 'sendScreen.choose')}
						</span>
					</>
				)}
			</p>
			<div
				className={cn(
					'grid w-full gap-2',
					onText ? 'grid-cols-3' : 'grid-cols-2'
				)}
			>
				<Button
					variant="ghost"
					className={tile}
					onClick={onFiles}
					data-pick-files
				>
					{!compact && <PickArt kind="files" />}
					{t('sendScreen.files')}
				</Button>
				<Button variant="ghost" className={tile} onClick={onFolder}>
					{!compact && <PickArt kind="folder" />}
					{t('sendScreen.folder')}
				</Button>
				{onText && (
					<Button variant="ghost" className={tile} onClick={onText}>
						{!compact && <PickArt kind="text" />}
						{t('sendScreen.text')}
					</Button>
				)}
			</div>
		</motion.section>
	)
}
