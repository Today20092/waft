import type { CSSProperties } from 'react'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

/** One stop on a send's way: this device, a holder, or who it is for. */
export interface RouteStop {
	key: string
	name: string
	/** A word or two on what happens there: "Sent", "Holding it", "Not yet". */
	note: string
	/** Where the send is: left it, there now, or not reached. */
	at: 'passed' | 'now' | 'ahead'
	/** Who stands there; a dot without one. */
	face?: Contact
	/** Copying to it: how far, in percent. */
	progress?: number
	/** It stopped there and needs the user. */
	warning?: boolean
}

/**
 * Where a send is, as stops in a row: the People map's route card draws dots,
 * a waiting send's sheet draws faces (#835). The words under each stop say the
 * state too, so it never rests on colour.
 */
export function SendRoute({
	stops,
	label,
}: {
	stops: RouteStop[]
	/** Its name for a screen reader, where nothing around it names it. */
	label?: string
}) {
	const faces = stops.some((s) => s.face)
	return (
		<ol
			aria-label={label}
			style={{ '--node': faces ? '40px' : '16px' } as CSSProperties}
			className={cn(
				'm-0 grid list-none auto-cols-fr grid-flow-col p-0 text-center text-muted-foreground',
				faces ? 'text-xs' : 'text-[11px]'
			)}
		>
			{stops.map((s, i) => (
				<li
					key={s.key}
					aria-current={s.at === 'now' ? 'step' : undefined}
					className="relative flex min-w-0 flex-col items-center gap-1 px-1"
				>
					{i < stops.length - 1 && (
						<span
							aria-hidden
							className={cn(
								'absolute top-[calc(var(--node)/2)] left-[calc(50%+var(--node)/2+6px)] w-[calc(100%-var(--node)-12px)] border-t',
								s.at === 'passed'
									? 'border-primary'
									: 'border-border border-dashed'
							)}
						/>
					)}
					{s.face ? (
						<span
							className={cn(
								'mb-1 rounded-full',
								s.at === 'now' && 'outline-2 outline-primary outline-offset-2',
								s.at === 'ahead' && 'opacity-80'
							)}
						>
							<ContactFace
								contact={s.face}
								size={40}
								showLabel={false}
								selected={s.at === 'passed'}
								progress={s.progress}
							/>
						</span>
					) : (
						<span
							aria-hidden
							className={cn(
								'grid size-4 place-items-center rounded-full',
								s.at === 'passed' && 'bg-primary text-primary-foreground',
								s.at === 'now' && 'border-2 border-primary',
								s.at === 'ahead' && 'bg-muted'
							)}
						>
							{s.at === 'passed' && '✓'}
						</span>
					)}
					<span className="max-w-full break-words font-medium text-foreground">
						{s.name}
					</span>
					<span className={cn(s.warning && 'text-warning-foreground')}>
						{s.note}
					</span>
				</li>
			))}
		</ol>
	)
}
