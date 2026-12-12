import { ArrowDownLeftIcon, ArrowUpRightIcon } from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

export interface HistoryEntry {
	direction: 'in' | 'out'
	title: string
	who: Contact
	when: string
	status: string
	tone?: 'muted' | 'success' | 'warning' | 'error'
	/** Stable key; falls back to title + when. */
	id?: string
	onClick?: () => void
	/** A next step on the row itself, such as Send again. */
	action?: { label: string; ariaLabel: string; onClick: () => void }
}

export const toneText = {
	muted: 'text-muted-foreground',
	success: 'text-success-foreground',
	warning: 'text-warning-foreground',
	error: 'text-destructive-foreground',
}

/** Recent transfers by day, led by the face of who it was with. */
export function HistoryList({
	groups,
}: {
	groups: { day: string; entries: HistoryEntry[] }[]
}) {
	return (
		<div className="flex flex-col gap-5">
			{groups.map((g) => (
				<section key={g.day} className="flex flex-col gap-1">
					<h2 className="font-semibold text-sm">{g.day}</h2>
					<ul className="relative -mx-2 flex flex-col">
						{/* Rows cascade in; a new transfer slides in at the top and pushes the rest down. */}
						<AnimatePresence mode="popLayout">
							{g.entries.map((e, i) => {
								// Under the title when there's an action, or several results
								// (`outcomeText`), so the row fits a phone.
								const below = !!e.action || e.status.includes(' · ')
								const Arrow =
									e.direction === 'in' ? ArrowDownLeftIcon : ArrowUpRightIcon
								return (
									<motion.li
										key={e.id ?? e.title + e.when}
										layout
										initial={{ opacity: 0, y: 8 }}
										animate={{
											opacity: 1,
											y: 0,
											transition: { delay: Math.min(i, 8) * 0.03 },
										}}
										exit={{ opacity: 0, scale: 0.96 }}
										className="relative flex items-center gap-3 rounded-2xl px-2 py-2 has-[>button:hover]:bg-muted/60"
									>
										{e.onClick && (
											// Transparent overlay so the row stays one tap target without re-nesting its layout.
											<button
												type="button"
												onClick={e.onClick}
												aria-label={e.title}
												className="absolute inset-0 z-10 rounded-2xl focus-visible:outline-2 focus-visible:outline-ring"
											/>
										)}
										<span className="relative">
											<ContactFace
												contact={e.who}
												size={40}
												showLabel={false}
											/>
											<Arrow
												weight="bold"
												className="absolute -right-1 -bottom-1 size-4 rounded-full bg-background p-0.5"
											/>
										</span>
										<span className="min-w-0 flex-1">
											<span className="block truncate font-medium text-sm">
												{e.title}
											</span>
											<span className="block truncate text-muted-foreground text-xs">
												{e.direction === 'in' ? 'From' : 'To'} {e.who.name}
												{e.who.device ? ` · ${e.who.device}` : ''} · {e.when}
											</span>
											{below && (
												<span
													className={cn(
														'block text-xs',
														toneText[e.tone ?? 'muted']
													)}
												>
													{e.status}
												</span>
											)}
										</span>
										{!below && (
											<span
												className={cn(
													// The longest single result wraps here; a word never does.
													'max-w-2/5 shrink-0 text-right text-xs',
													toneText[e.tone ?? 'muted']
												)}
											>
												{e.status}
											</span>
										)}
										{e.action && (
											// Above the row's overlay, so it is its own tap target.
											<Button
												size="sm"
												className="relative z-20 shrink-0"
												aria-label={e.action.ariaLabel}
												onClick={e.action.onClick}
											>
												{e.action.label}
											</Button>
										)}
									</motion.li>
								)
							})}
						</AnimatePresence>
					</ul>
				</section>
			))}
		</div>
	)
}
