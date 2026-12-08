import { UploadSimpleIcon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'

/**
 * Where files and folders go in. The whole window takes drops (see
 * useFileDrop); this highlights while something is dragged over it. The
 * buttons work everywhere.
 */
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
	return (
		// Swells a little while files hover over it, as if ready to catch them.
		<motion.section
			aria-label={t('sendScreen.dropLabel')}
			animate={{ scale: dragging ? 1.02 : 1 }}
			transition={spring.bouncy}
			className={cn(
				'flex flex-col items-center justify-center gap-3 rounded-3xl border-2 border-dashed px-4 text-center transition-colors',
				compact ? 'py-5' : 'py-10',
				dragging ? 'border-primary bg-primary/10' : 'border-border bg-muted/30'
			)}
		>
			<motion.span
				aria-hidden
				animate={dragging ? { y: [0, -5, 0] } : { y: 0 }}
				transition={
					dragging
						? {
								duration: 0.9,
								repeat: Number.POSITIVE_INFINITY,
								ease: 'easeInOut',
							}
						: spring.snappy
				}
			>
				<UploadSimpleIcon
					className={cn(
						'size-6 transition-colors',
						dragging ? 'text-primary' : 'text-muted-foreground'
					)}
				/>
			</motion.span>
			<p className="text-muted-foreground text-sm" aria-live="polite">
				{dragging ? (
					t('sendScreen.dropNow')
				) : (
					<>
						<span className="hidden @3xl:inline">
							{t('sendScreen.dropHint')}
						</span>
						<span className="@3xl:hidden">{t('sendScreen.choose')}</span>
					</>
				)}
			</p>
			<div className="flex gap-2">
				<Button size="sm" variant="outline" onClick={onFiles} data-pick-files>
					{t('sendScreen.files')}
				</Button>
				<Button size="sm" variant="outline" onClick={onFolder}>
					{t('sendScreen.folder')}
				</Button>
				{onText && (
					<Button size="sm" variant="outline" onClick={onText}>
						{t('sendScreen.text')}
					</Button>
				)}
			</div>
		</motion.section>
	)
}
