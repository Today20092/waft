import { UploadSimpleIcon } from '@phosphor-icons/react'
import type { DOMAttributes } from 'react'
import { Button } from '@/components/ui/button'

/** Where files and folders go in. Drag-and-drop on desktop; buttons work everywhere. */
export function DropTarget({
	compact,
	onFiles,
	onFolder,
	dragProps,
}: {
	compact?: boolean
	onFiles?: () => void
	onFolder?: () => void
	/** Drag-and-drop handlers (e.g. useDragDrop's dropzoneDragProps). */
	dragProps?: DOMAttributes<HTMLElement>
}) {
	return (
		<section
			{...dragProps}
			className={`flex flex-col items-center justify-center gap-3 rounded-3xl border-2 border-dashed border-border bg-muted/30 px-4 text-center ${compact ? 'py-5' : 'py-10'}`}
		>
			<UploadSimpleIcon className="size-6 text-muted-foreground" />
			<p className="text-muted-foreground text-sm">
				<span className="hidden @3xl:inline">
					Drop files or folders here, or{' '}
				</span>
				<span className="@3xl:hidden">Choose what to send</span>
			</p>
			<div className="flex gap-2">
				<Button size="sm" variant="outline" onClick={onFiles}>
					Files
				</Button>
				<Button size="sm" variant="outline" onClick={onFolder}>
					Folder
				</Button>
			</div>
		</section>
	)
}
