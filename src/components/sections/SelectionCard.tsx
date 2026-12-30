import {
	FileArchiveIcon,
	FileIcon,
	FilePdfIcon,
	FileTextIcon,
	FolderSimpleIcon,
	ImageIcon,
	MusicNoteIcon,
	VideoIcon,
	XIcon,
} from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { type ReactNode, useId, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { cn } from '@/lib/utils'

// Colour-coded type tiles: recognisable at a glance in a short list.
const types = [
	{
		test: /^(jpe?g|png|gif|webp|heic|heif|svg|avif)$/,
		Icon: ImageIcon,
		tint: 'bg-pink-500/12 text-pink-600 dark:text-pink-400',
	},
	{
		test: /^(mp4|mov|mkv|avi|webm|m4v)$/,
		Icon: VideoIcon,
		tint: 'bg-violet-500/12 text-violet-600 dark:text-violet-400',
	},
	{
		test: /^(mp3|wav|flac|m4a|aac|ogg)$/,
		Icon: MusicNoteIcon,
		tint: 'bg-cyan-500/12 text-cyan-700 dark:text-cyan-400',
	},
	{
		test: /^pdf$/,
		Icon: FilePdfIcon,
		tint: 'bg-red-500/12 text-red-600 dark:text-red-400',
	},
	{
		test: /^(zip|rar|7z|gz|tar)$/,
		Icon: FileArchiveIcon,
		tint: 'bg-orange-500/12 text-orange-600 dark:text-orange-400',
	},
	{
		test: /^(docx?|txt|md|rtf|pages|xlsx?|csv|pptx?|key)$/,
		Icon: FileTextIcon,
		tint: 'bg-blue-500/12 text-blue-600 dark:text-blue-400',
	},
]
export function TypeTile({
	name,
	folder,
	className,
	iconClassName,
}: {
	name: string
	folder?: boolean
	className?: string
	iconClassName?: string
}) {
	const ext = name.split('.').pop()?.toLowerCase() ?? ''
	const t = folder
		? {
				Icon: FolderSimpleIcon,
				tint: 'bg-amber-500/15 text-amber-600 dark:text-amber-400',
			}
		: (types.find((x) => x.test.test(ext)) ?? {
				Icon: FileIcon,
				tint: 'bg-muted text-muted-foreground',
			})
	return (
		<span
			className={cn(
				'grid size-8 shrink-0 place-items-center rounded-xl',
				t.tint,
				className
			)}
		>
			<t.Icon weight="fill" className={cn('size-4.5', iconClassName)} />
		</span>
	)
}

import { spring } from '@/lib/motion'

export interface Item {
	name: string
	size: string
	kind: 'file' | 'folder' | 'image' | 'video'
	detail?: string
}

/**
 * What is being sent, in one line: who gets it is the bigger question. "Add or
 * remove" opens the list, with `children` (ways to add more) below it.
 */
export function SelectionCard({
	title,
	total,
	items,
	onClear,
	onRemove,
	children,
}: {
	title: string
	total: string
	items: Item[]
	onClear: () => void
	onRemove: (index: number) => void
	children?: ReactNode
}) {
	const { t } = useTranslation()
	const [editing, setEditing] = useState(false)
	const [expanded, setExpanded] = useState(false)
	const id = useId()
	const shown = expanded ? items : items.slice(0, 3)
	const hidden = items.length - shown.length
	const list = useRef<HTMLUListElement>(null)
	// The pressed × goes with its row: keep keyboard focus on the row that took its place.
	const removeAt = (i: number) => {
		onRemove(i)
		requestAnimationFrame(() => {
			const xs = list.current?.querySelectorAll<HTMLElement>('[data-remove]')
			xs?.[Math.min(i, xs.length - 1)]?.focus()
		})
	}
	const only = items.length === 1 ? items[0] : undefined
	return (
		<>
			<motion.section
				initial={{ opacity: 0, y: 16, scale: 0.97 }}
				animate={{ opacity: 1, y: 0, scale: 1 }}
				transition={spring.bouncy}
				className="rounded-3xl bg-muted/60"
			>
				<header className="flex items-center gap-3 py-2.5 ps-3 pe-2">
					<span aria-hidden className="flex shrink-0 -space-x-2">
						{items.slice(0, 3).map(({ name, kind }, i) => (
							// The page's own colour under each tint, so the tiles don't show through.
							<span
								// biome-ignore lint/suspicious/noArrayIndexKey: names can repeat and tiles hold no state
								key={`${i}:${name}`}
								className="rounded-xl bg-background ring-2 ring-background"
							>
								<TypeTile name={name} folder={kind === 'folder'} />
							</span>
						))}
					</span>
					<div className="min-w-0 flex-1">
						<div className="truncate font-medium text-sm">
							{only?.name ?? title}
						</div>
						<div className="truncate text-muted-foreground text-xs">
							{[only?.detail, total].filter(Boolean).join(' · ')}
						</div>
					</div>
					<Button
						variant="ghost"
						size="sm"
						className="text-muted-foreground"
						aria-expanded={editing}
						aria-controls={id}
						data-edit-files
						onClick={() => setEditing(!editing)}
					>
						{t(editing ? 'sendScreen.editDone' : 'sendScreen.edit')}
					</Button>
				</header>
				<div id={id} hidden={!editing}>
					{editing && (
						<>
							<ul ref={list}>
								{shown.map(({ name, size, kind, detail }, i) => (
									<li
										// biome-ignore lint/suspicious/noArrayIndexKey: names can repeat and rows hold no state
										key={`${i}:${name}`}
										className="flex items-center gap-3 px-3 py-1.5 text-sm"
									>
										<TypeTile name={name} folder={kind === 'folder'} />
										<span className="min-w-0 flex-1 truncate">{name}</span>
										<span className="shrink-0 text-muted-foreground text-xs tabular-nums">
											{detail ? `${detail} · ` : ''}
											{size}
										</span>
										<Button
											variant="ghost"
											size="icon-xl"
											className="-my-1.5 -mr-1 text-muted-foreground"
											aria-label={t('sendScreen.removeItem', { name })}
											data-remove
											onClick={() => removeAt(i)}
										>
											<XIcon />
										</Button>
									</li>
								))}
							</ul>
							<div className="flex justify-between px-2 pb-2">
								{items.length > 3 && (
									<Button
										variant="ghost"
										size="sm"
										className="text-muted-foreground"
										aria-expanded={expanded}
										onClick={() => setExpanded(!expanded)}
									>
										{expanded
											? t('sendScreen.showFewer')
											: t('sendScreen.more', { count: hidden })}
									</Button>
								)}
								{/* Words, not a ×: a × here would read as one more row's remove. */}
								<Button
									variant="ghost"
									size="sm"
									className="ms-auto text-muted-foreground"
									aria-label={t('sendScreen.clear')}
									onClick={onClear}
								>
									{t('sendScreen.clearShort')}
								</Button>
							</div>
						</>
					)}
				</div>
			</motion.section>
			{editing && children}
		</>
	)
}
