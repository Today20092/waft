import { UploadSimpleIcon } from '@phosphor-icons/react'
import { useTranslation } from '@/i18n'
import { cn } from '@/lib/utils'

/** Frames the whole window while files are dragged over it: a drop lands on any screen, over any sheet. */
export function DropOverlay({ show }: { show: boolean }) {
	const { t } = useTranslation()
	return (
		<div
			aria-hidden={!show}
			className={cn(
				'pointer-events-none fixed inset-0 z-70 flex items-end justify-center border-4 border-primary bg-primary/10 pb-24 transition-opacity duration-(--fade-fast)',
				!show && 'opacity-0'
			)}
		>
			<p className="flex items-center gap-2 rounded-full bg-primary px-5 py-2.5 font-medium text-primary-foreground text-sm shadow-lg">
				<UploadSimpleIcon aria-hidden className="size-5" />
				{t('sendScreen.dropNow')}
			</p>
		</div>
	)
}
