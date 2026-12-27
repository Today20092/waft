import type { ReactNode } from 'react'
import { Swap } from '@/components/motion/swap'
import {
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerTitle,
} from '@/components/ui/drawer'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

interface Progress {
	who: Contact
	/** What it carries, by name. */
	item: string
	/** 0–100 */
	value: number
	done?: boolean
	/** Under the bar: percent, speed and time left, or how it ended. */
	line: string
}

/** The sheet's body: who, what, the bar and what to say about it. */
export function TransferProgress({ who, item, value, done, line }: Progress) {
	return (
		<>
			<div className="flex items-center gap-3">
				<ContactFace contact={who} size={48} showLabel={false} />
				<span className="line-clamp-2 min-w-0 break-words font-medium text-sm">
					{item}
				</span>
			</div>
			<div
				role="progressbar"
				aria-label={item}
				aria-valuemin={0}
				aria-valuemax={100}
				aria-valuenow={value}
				className="h-2 overflow-hidden rounded-full bg-muted"
			>
				<div
					className={cn(
						'h-full rounded-full transition-[width] duration-(--fade-slow) motion-reduce:transition-none',
						done ? 'bg-success' : 'bg-primary'
					)}
					style={{ width: `${value}%` }}
				/>
			</div>
			<p className="m-0 min-h-10 text-muted-foreground text-sm tabular-nums">
				{/* By its end: the line carries a live speed. */}
				<Swap on={!!done}>{line}</Swap>
			</p>
		</>
	)
}

/**
 * One transfer in a sheet: who, what, how far. Running and finished draw the
 * same parts, so nothing moves when it ends with the sheet open.
 */
export function TransferSheet({
	title,
	who,
	item,
	value,
	done,
	line,
	children,
	actions,
}: Progress & {
	title: string
	children?: ReactNode
	/** Two buttons, side by side: the quiet one first. */
	actions: ReactNode
}) {
	return (
		<>
			<DrawerHeader>
				<DrawerTitle className="truncate pe-8 leading-tight">
					{title}
				</DrawerTitle>
			</DrawerHeader>
			<DrawerPanel className="flex flex-col gap-4">
				<TransferProgress
					who={who}
					item={item}
					value={value}
					done={done}
					line={line}
				/>
			</DrawerPanel>
			{children}
			<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
				{actions}
			</DrawerFooter>
		</>
	)
}
