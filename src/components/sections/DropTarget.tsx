import { UploadSimpleIcon } from '@phosphor-icons/react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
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
}: {
	compact?: boolean
	dragging?: boolean
	onFiles?: () => void
	onFolder?: () => void
}) {
	const { t } = useTranslation()
	return (
		<section
			aria-label={t('sendScreen.dropLabel')}
			className={cn(
				'flex flex-col items-center justify-center gap-3 rounded-3xl border-2 border-dashed px-4 text-center transition-colors',
				compact ? 'py-5' : 'py-10',
				dragging ? 'border-primary bg-primary/10' : 'border-border bg-muted/30'
			)}
		>
			<UploadSimpleIcon
				aria-hidden
				className={cn(
					'size-6',
					dragging ? 'text-primary' : 'text-muted-foreground'
				)}
			/>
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
				<Button size="sm" variant="outline" onClick={onFiles}>
					{t('sendScreen.files')}
				</Button>
				<Button size="sm" variant="outline" onClick={onFolder}>
					{t('sendScreen.folder')}
				</Button>
			</div>
		</section>
	)
}
