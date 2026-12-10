import { useNavigate } from 'react-router-dom'
import { HeldList } from '@/components/sections/HoldingSettings'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { useHolding } from '@/core'
import { useTranslation } from '@/i18n'
import { formatFileSize } from '@/lib/format'

/**
 * History's "Holding for others": the sends this desktop keeps for devices
 * that are off (ADR 0013). Only desktops hold, and only while something is held.
 */
export function HoldingForOthers() {
	const { t } = useTranslation()
	const navigate = useNavigate()
	const holding = useHolding()
	if (!holding?.available || holding.items.length === 0) return null
	const size = holding.items.reduce((sum, h) => sum + h.size, 0)
	return (
		<section aria-labelledby="holding-title" className="flex flex-col gap-3">
			<div className="flex items-center justify-between gap-3 px-1">
				<h2
					id="holding-title"
					className="m-0 font-medium text-muted-foreground text-xs"
				>
					{t('history.holding')}
					<span className="font-normal">
						{' · '}
						{t('history.holdingSummary', {
							count: holding.items.length,
							size: formatFileSize(size),
						})}
					</span>
				</h2>
				<Button
					size="xs"
					variant="ghost"
					className="rounded-full"
					aria-label={t('holding.manageLabel')}
					onClick={() => navigate('/settings/holding')}
				>
					{t('holding.manage')}
				</Button>
			</div>
			{holding.folderMissing && (
				<StatusNotice tone="warning" title={t('holding.summaryMissing')}>
					{t('holding.folderMissingBody')}
				</StatusNotice>
			)}
			<HeldList items={holding.items} />
		</section>
	)
}
