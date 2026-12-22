import { useTranslation } from '@/i18n'
import { noteParts, type ReleaseNotes } from '@/lib/release-notes'
import { cn } from '@/lib/utils'

/**
 * The "What's new" and "Fixes" bullets of recent releases, newest first. The one this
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
						<Bullets lines={r.notes} muted={!mine} />
						{r.fixes.length > 0 && (
							<>
								<h4 className="mt-1 font-medium text-muted-foreground text-xs">
									{t('whatsNew.fixes')}
								</h4>
								<Bullets lines={r.fixes} muted={!mine} />
							</>
						)}
					</li>
				)
			})}
		</ol>
	)
}

function Note({ line }: { line: string }) {
	return noteParts(line).map(({ text, kind, href }, i) => {
		// biome-ignore-start lint/suspicious/noArrayIndexKey: a line's parts never reorder.
		if (kind === 'bold')
			return (
				<strong key={i} className="font-semibold">
					{text}
				</strong>
			)
		if (kind === 'code')
			return (
				<code key={i} className="font-mono">
					{text}
				</code>
			)
		if (kind === 'link')
			return (
				<a
					key={i}
					href={href}
					target="_blank"
					rel="noopener noreferrer"
					className="underline underline-offset-4 hover:text-foreground"
				>
					{text}
				</a>
			)
		return text
		// biome-ignore-end lint/suspicious/noArrayIndexKey: a line's parts never reorder.
	})
}

function Bullets({ lines, muted }: { lines: string[]; muted: boolean }) {
	return (
		<ul
			className={cn(
				'flex list-disc flex-col gap-1.5 pl-5 text-sm marker:text-muted-foreground/60',
				muted && 'text-muted-foreground'
			)}
		>
			{lines.map((n, i) => (
				// biome-ignore lint/suspicious/noArrayIndexKey: a release may repeat a line, and the list never reorders.
				<li key={i} className="wrap-anywhere">
					<Note line={n} />
				</li>
			))}
		</ul>
	)
}
