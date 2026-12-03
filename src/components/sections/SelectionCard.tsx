import {
	FileArchiveIcon,
	FileIcon,
	FilePdfIcon,
	FileTextIcon,
	FolderSimpleIcon,
	ImageIcon,
	MusicNoteIcon,
	VideoIcon,
} from '@phosphor-icons/react'
import { motion } from 'motion/react'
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
function TypeTile({ name, folder }: { name: string; folder?: boolean }) {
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
				t.tint
			)}
		>
			<t.Icon weight="fill" className="size-4.5" />
		</span>
	)
}

import { Button } from '@/components/ui/button'
import { spring } from '@/lib/motion'

export interface Item {
	name: string
	size: string
	kind: 'file' | 'folder' | 'image' | 'video'
	detail?: string
}

/** What is being sent or received: count, total, and the first few items. */
export function SelectionCard({
	title,
	total,
	items,
	from,
	editable,
}: {
	title: string
	total: string
	items: Item[]
	from?: string
	editable?: boolean
}) {
	const shown = items.slice(0, 3)
	return (
		<motion.section
			initial={{ opacity: 0, y: 16, scale: 0.97 }}
			animate={{ opacity: 1, y: 0, scale: 1 }}
			transition={spring.bouncy}
			className="rounded-3xl bg-muted/60"
		>
			<header className="flex items-center gap-3 px-4 pt-3 pb-1">
				<div className="min-w-0 flex-1">
					<div className="font-medium text-sm">{title}</div>
					<div className="text-muted-foreground text-xs">
						{from ? `From ${from} · ` : ''}
						{total}
					</div>
				</div>
				{editable && (
					<Button size="sm" variant="ghost">
						Edit
					</Button>
				)}
			</header>
			<ul className="pb-2">
				{shown.map(({ name, size, kind, detail }) => {
					return (
						<li
							key={name}
							className="flex items-center gap-3 px-4 py-1.5 text-sm"
						>
							<TypeTile name={name} folder={kind === 'folder'} />
							<span className="min-w-0 flex-1 truncate">{name}</span>
							<span className="shrink-0 text-muted-foreground text-xs tabular-nums">
								{detail ? `${detail} · ` : ''}
								{size}
							</span>
						</li>
					)
				})}
				{items.length > shown.length && (
					<li className="px-4 py-1.5 text-muted-foreground text-xs">
						+ {items.length - shown.length} more
					</li>
				)}
			</ul>
		</motion.section>
	)
}
