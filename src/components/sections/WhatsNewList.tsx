import { useTranslation } from '@/i18n'
import type { ReleaseNotes } from '@/lib/release-notes'
import { cn } from '@/lib/utils'

/**
 * The "What's new" bullets of recent releases, newest first. The one this
 * app runs leads at full strength; earlier ones step back, since they only
 * fill in what someone skipped.
 */
export function WhatsNewList({
	releases,
	current,
}: {
	releases: ReleaseNotes[]
	current: string
}) {
	const { t } = useTranslation()
	return (
		<ol className="flex flex-col gap-6">
			{releases.map((r) => {
				const mine = r.version === current
				return (
					<li key={r.version} className="flex flex-col gap-2">
						<div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
							<h3
								className={cn(
									'tabular-nums',
									mine ? 'font-semibold text-base' : 'font-medium text-sm'
								)}
							>
								{r.version}
							</h3>
							{mine && (
								<span className="rounded-full bg-primary/10 px-2 py-0.5 font-medium text-primary text-xs">
									{t('whatsNew.youHaveThis')}
								</span>
							)}
							{r.prerelease && (
								<span className="text-muted-foreground text-xs">
									{t('whatsNew.preview')}
								</span>
							)}
							<time
								dateTime={r.date.toISOString()}
								className="ml-auto text-muted-foreground text-xs"
							>
								{r.date.toLocaleDateString(undefined, {
									month: 'short',
									day: 'numeric',
								})}
							</time>
						</div>
						<ul
							className={cn(
								'flex list-disc flex-col gap-1.5 pl-5 text-sm marker:text-muted-foreground/60',
								!mine && 'text-muted-foreground'
							)}
						>
							{r.notes.map((n, i) => (
								// biome-ignore lint/suspicious/noArrayIndexKey: a release may repeat a line, and the list never reorders.
								<li key={i}>{n}</li>
							))}
						</ul>
					</li>
				)
			})}
		</ol>
	)
}
