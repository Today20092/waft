import { FolderSimpleIcon } from '@phosphor-icons/react'
import { type ReactNode, useId } from 'react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'

/** A titled card on a contact's page. */
function Card({ title, children }: { title: string; children: ReactNode }) {
	const heading = useId()
	return (
		<section aria-labelledby={heading} className="flex flex-col gap-2">
			<h2
				id={heading}
				className="font-medium text-muted-foreground text-xs uppercase tracking-wide"
			>
				{title}
			</h2>
			<div className="flex flex-col gap-3 rounded-3xl bg-muted/60 p-4">
				{children}
			</div>
		</section>
	)
}

/** One folder: its name, a line about it, and one action. */
function FolderRow({
	label,
	detail,
	action,
	actionLabel,
	onAction,
}: {
	label: string
	detail: string
	action: string
	actionLabel: string
	onAction: () => void
}) {
	return (
		<li className="flex items-center gap-3">
			<FolderSimpleIcon
				aria-hidden
				className="size-5 shrink-0 text-muted-foreground"
			/>
			<span className="min-w-0 flex-1">
				<span className="block break-all font-medium text-sm">{label}</span>
				<span className="block text-muted-foreground text-xs">{detail}</span>
			</span>
			<Button
				variant="ghost"
				size="sm"
				className="rounded-full"
				aria-label={actionLabel}
				onClick={onAction}
			>
				{action}
			</Button>
		</li>
	)
}

/** A contact's Drop folders: files saved into one go to `name` by themselves. */
export function DropFolderSection({
	name,
	folders,
	onAdd,
	onRemove,
	onResume,
}: {
	name: string
	folders: { id: string; path: string; declined?: boolean }[]
	onAdd: () => void
	onRemove: (id: string) => void
	onResume: (id: string) => void
}) {
	const { t } = useTranslation()
	return (
		<Card title={t('dropFolder.title')}>
			{folders.length === 0 ? (
				<p className="m-0 text-muted-foreground text-sm">
					{t('dropFolder.hint', { name })}
				</p>
			) : (
				<ul className="m-0 flex list-none flex-col gap-3 p-0">
					{folders.map((f) =>
						f.declined ? (
							<FolderRow
								key={f.id}
								label={f.path}
								detail={t('dropFolder.declined', { name })}
								action={t('dropFolder.resume')}
								actionLabel={t('dropFolder.resumeLabel', {
									name,
									path: f.path,
								})}
								onAction={() => onResume(f.id)}
							/>
						) : (
							<FolderRow
								key={f.id}
								label={f.path}
								detail={t('dropFolder.watching', { name })}
								action={t('dropFolder.remove')}
								actionLabel={t('dropFolder.removeLabel', { path: f.path })}
								onAction={() => onRemove(f.id)}
							/>
						)
					)}
				</ul>
			)}
			<Button
				variant="secondary"
				className="self-start rounded-full"
				onClick={onAdd}
			>
				{t('dropFolder.add')}
			</Button>
		</Card>
	)
}

/**
 * The contact's Drop folders this device accepted: their files arrive
 * unasked in `savesTo`. Stop makes the next one ask again.
 */
export function AcceptedDropFolders({
	name,
	folders,
	onStop,
}: {
	name: string
	folders: { id: string; name: string; savesTo: string }[]
	onStop: (id: string) => void
}) {
	const { t } = useTranslation()
	return (
		<Card title={t('dropFolder.acceptedTitle', { name })}>
			<ul className="m-0 flex list-none flex-col gap-3 p-0">
				{folders.map((f) => (
					<FolderRow
						key={f.id}
						label={f.name}
						detail={t('dropFolder.acceptedSavesTo', { path: f.savesTo })}
						action={t('dropFolder.stop')}
						actionLabel={t('dropFolder.stopLabel', { folder: f.name })}
						onAction={() => onStop(f.id)}
					/>
				))}
			</ul>
		</Card>
	)
}
