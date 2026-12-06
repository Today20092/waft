import { FolderSimpleIcon } from '@phosphor-icons/react'
import { Fragment, type ReactNode, useId } from 'react'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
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

/** One folder: its name, a line about it, and its actions. */
function FolderRow({
	label,
	detail,
	live,
	children,
}: {
	label: string
	detail: string
	/** Announce changes to `detail`: it is the folder's status. */
	live?: boolean
	children: ReactNode
}) {
	return (
		<li className="flex items-center gap-3">
			<FolderSimpleIcon
				aria-hidden
				className="size-5 shrink-0 text-muted-foreground"
			/>
			<span className="min-w-0 flex-1">
				<span className="block break-all font-medium text-sm">{label}</span>
				<span
					role={live ? 'status' : undefined}
					className="block text-muted-foreground text-xs"
				>
					{detail}
				</span>
			</span>
			{children}
		</li>
	)
}

function RowButton({
	label,
	children,
	onClick,
}: {
	label: string
	children: ReactNode
	onClick: () => void
}) {
	return (
		<Button
			variant="ghost"
			size="sm"
			className="rounded-full"
			aria-label={label}
			onClick={onClick}
		>
			{children}
		</Button>
	)
}

/** A Drop folder as its contact's page shows it. */
export type DropFolderView = {
	id: string
	path: string
	declined?: boolean
	paused?: boolean
	/** New files waiting a moment before they go, which Unsend can skip. */
	pending?: { path: string; name: string }[]
	/** Files the Outbox keeps here until the receiver is back. */
	holding?: number
}

/** The folder's state in plain words, most pressing first. */
function useStatus(name: string) {
	const { t } = useTranslation()
	return (f: DropFolderView) => {
		if (f.declined) return t('dropFolder.declined', { name })
		if (f.paused) return t('dropFolder.paused')
		if (f.pending?.length)
			return t('dropFolder.sending', { count: f.pending.length })
		if (f.holding) return t('dropFolder.holding', { name, count: f.holding })
		return t('dropFolder.upToDate', { name })
	}
}

/** A contact's Drop folders: files saved into one go to `name` by themselves. */
export function DropFolderSection({
	name,
	folders,
	onAdd,
	onRemove,
	onResume,
	onPause,
	onUnsend,
}: {
	name: string
	folders: DropFolderView[]
	onAdd: () => void
	onRemove: (id: string) => void
	onResume: (id: string) => void
	onPause: (id: string, paused: boolean) => void
	onUnsend: (id: string, file: { path: string; name: string }) => void
}) {
	const { t } = useTranslation()
	const status = useStatus(name)
	return (
		<Card title={t('dropFolder.title')}>
			{folders.length === 0 ? (
				<p className="m-0 text-muted-foreground text-sm">
					{t('dropFolder.hint', { name })}
				</p>
			) : (
				<ul className="m-0 flex list-none flex-col gap-3 p-0">
					{folders.map((f) => (
						<Fragment key={f.id}>
							<FolderRow label={f.path} detail={status(f)} live>
								{f.declined ? (
									<RowButton
										label={t('dropFolder.resumeLabel', { name, path: f.path })}
										onClick={() => onResume(f.id)}
									>
										{t('dropFolder.resume')}
									</RowButton>
								) : (
									<>
										<Switch
											checked={!f.paused}
											onCheckedChange={(on) => onPause(f.id, !on)}
											aria-label={t('dropFolder.sendLabel', { path: f.path })}
										/>
										<RowButton
											label={t('dropFolder.removeLabel', { path: f.path })}
											onClick={() => onRemove(f.id)}
										>
											{t('dropFolder.remove')}
										</RowButton>
									</>
								)}
							</FolderRow>
							{!f.declined &&
								!f.paused &&
								f.pending?.map((p) => (
									<li
										key={p.path}
										className="flex items-center gap-3 rounded-2xl bg-background py-1 pr-1 pl-4"
									>
										<span className="min-w-0 flex-1 break-all text-sm">
											{t('dropFolder.sendingFile', { file: p.name, name })}
										</span>
										<RowButton
											label={t('dropFolder.unsendLabel', { file: p.name })}
											onClick={() => onUnsend(f.id, p)}
										>
											{t('dropFolder.unsend')}
										</RowButton>
									</li>
								))}
						</Fragment>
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
					>
						<RowButton
							label={t('dropFolder.stopLabel', { folder: f.name })}
							onClick={() => onStop(f.id)}
						>
							{t('dropFolder.stop')}
						</RowButton>
					</FolderRow>
				))}
			</ul>
		</Card>
	)
}
