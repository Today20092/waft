import { FolderSimpleIcon } from '@phosphor-icons/react'
import { useId } from 'react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'

/** A contact's Drop folders: files saved into one go to `name` by themselves. */
export function DropFolderSection({
	name,
	folders,
	onAdd,
	onRemove,
}: {
	name: string
	folders: { id: string; path: string }[]
	onAdd: () => void
	onRemove: (id: string) => void
}) {
	const { t } = useTranslation()
	const heading = useId()
	return (
		<section aria-labelledby={heading} className="flex flex-col gap-2">
			<h2
				id={heading}
				className="font-medium text-muted-foreground text-xs uppercase tracking-wide"
			>
				{t('dropFolder.title')}
			</h2>
			<div className="flex flex-col gap-3 rounded-3xl bg-muted/60 p-4">
				{folders.length === 0 ? (
					<p className="m-0 text-muted-foreground text-sm">
						{t('dropFolder.hint', { name })}
					</p>
				) : (
					<ul className="m-0 flex list-none flex-col gap-3 p-0">
						{folders.map((f) => (
							<li key={f.id} className="flex items-center gap-3">
								<FolderSimpleIcon
									aria-hidden
									className="size-5 shrink-0 text-muted-foreground"
								/>
								<span className="min-w-0 flex-1">
									<span className="block break-all font-medium text-sm">
										{f.path}
									</span>
									<span className="block text-muted-foreground text-xs">
										{t('dropFolder.watching', { name })}
									</span>
								</span>
								<Button
									variant="ghost"
									size="sm"
									className="rounded-full"
									aria-label={t('dropFolder.removeLabel', { path: f.path })}
									onClick={() => onRemove(f.id)}
								>
									{t('dropFolder.remove')}
								</Button>
							</li>
						))}
					</ul>
				)}
				<Button
					variant="secondary"
					className="self-start rounded-full"
					onClick={onAdd}
				>
					{t('dropFolder.add')}
				</Button>
			</div>
		</section>
	)
}
