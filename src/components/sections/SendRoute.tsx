import {
	ArrowRightIcon,
	CheckIcon,
	LaptopIcon,
	LockKeyIcon,
} from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import type { CSSProperties } from 'react'
import { spring } from '@/lib/motion'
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
	holderView = false,
}: {
	holderView?: boolean
	stops: RouteStop[]
	/** Its name for a screen reader, where nothing around it names it. */
	label?: string
}) {
	const size = holderView ? 56 : 40
	const faces = stops.some((s) => s.face)
	return (
		<ol
			aria-label={label}
			style={{ '--node': faces ? `${size}px` : '16px' } as CSSProperties}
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
									? holderView
										? 'border-success-foreground'
										: 'border-primary'
									: holderView
										? 'border-primary border-dashed'
										: 'border-border border-dashed'
							)}
						>
							{holderView && (
								<span className="absolute left-1/2 top-0 grid size-6 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full bg-card text-primary">
									{/* The arrow turns into the check, as the copy button's icon does. */}
									<AnimatePresence mode="popLayout" initial={false}>
										<motion.span
											key={s.at === 'passed' ? 'passed' : 'ahead'}
											initial={{ scale: 0.5, opacity: 0 }}
											animate={{ scale: 1, opacity: 1 }}
											exit={{ scale: 0.5, opacity: 0 }}
											transition={spring.bouncy}
											className="grid"
										>
											{s.at === 'passed' ? (
												<CheckIcon
													weight="bold"
													className="size-5 rounded-full bg-success-foreground p-1 text-background"
												/>
											) : (
												<ArrowRightIcon weight="bold" />
											)}
										</motion.span>
									</AnimatePresence>
								</span>
							)}
						</span>
					)}
					{holderView && s.at === 'now' ? (
						<span
							aria-hidden
							className="relative mb-1 grid size-14 place-items-center text-primary"
						>
							<LaptopIcon weight="duotone" className="absolute size-18" />
							<LockKeyIcon
								weight="fill"
								className="absolute top-3 size-5 text-success-foreground"
							/>
						</span>
					) : s.face ? (
						<span
							className={cn(
								'mb-1 rounded-full',
								s.at === 'now' && 'outline-2 outline-primary outline-offset-2',
								!holderView && s.at === 'ahead' && 'opacity-80'
							)}
						>
							<ContactFace
								contact={s.face}
								size={size}
								showLabel={false}
								selected={!holderView && s.at === 'passed'}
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
					<span
						className={cn(
							'max-w-full wrap-anywhere font-medium text-foreground',
							holderView && 'font-bold text-sm'
						)}
					>
						{s.name}
					</span>
					<span
						className={cn(
							holderView &&
								s.at === 'now' &&
								'font-bold text-success-foreground',
							s.warning && 'text-warning-foreground'
						)}
					>
						{s.note}
					</span>
				</li>
			))}
		</ol>
	)
}
