import {
	ArrowDownLeftIcon,
	ArrowUpRightIcon,
	XIcon,
} from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { cascade } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

export interface HistoryEntry {
	direction: 'in' | 'out'
	title: string
	who: Contact
	when: string
	status: string
	tone?: 'muted' | 'success' | 'warning' | 'error'
	/** Keep the status under the title: it was there before its actions left. */
	below?: boolean
	/** Stable key; falls back to title + when. */
	id?: string
	onClick?: () => void
	/** Next steps on the row itself, such as Send again. */
	actions?: { label: string; ariaLabel: string; onClick: () => void }[]
	/** Sets the row aside without doing any of them: a ✕ after its actions. */
	dismiss?: { ariaLabel: string; onClick: () => void }
}

export const toneText = {
	muted: 'text-muted-foreground',
	success: 'text-success-foreground',
	warning: 'text-warning-foreground',
	error: 'text-destructive-foreground',
}

/** Recent transfers, by day when groups name one, led by the face of who it
 * was with. */
export function HistoryList({
	groups,
}: {
	groups: { day?: string; entries: HistoryEntry[] }[]
}) {
	const { t } = useTranslation()
	return (
		<div className="flex flex-col gap-5">
			{groups.map((g) => (
				<section key={g.day ?? ''} className="flex flex-col gap-1">
					{g.day && (
						<h3 className="px-1 font-medium text-muted-foreground text-xs">
							{g.day}
						</h3>
					)}
					<ul className="relative flex flex-col divide-y divide-border/70 rounded-3xl bg-muted/60 px-1.5 py-1">
						{/* Rows cascade in; a new transfer slides in at the top and pushes the rest down. */}
						<AnimatePresence mode="popLayout">
							{g.entries.map((e, i) => {
								// Under the title when there's an action, or several results
								// (`outcomeText`), so the row fits a phone.
								const acts = !!e.actions?.length || !!e.dismiss
								const below = e.below || acts || e.status.includes(' · ')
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
											transition: cascade(i),
										}}
										exit={{ opacity: 0, scale: 0.96 }}
										className="relative flex flex-wrap items-center gap-x-3 gap-y-1 px-2 py-2 has-[>button:hover]:bg-muted/60"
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
										<span
											className={cn(
												'min-w-0 flex-1',
												// Narrow: the actions wrap below instead of squeezing the words.
												below && 'basis-40'
											)}
										>
											<span className="block truncate font-medium text-sm">
												{e.title}
											</span>
											<span className="block truncate text-muted-foreground text-xs">
												{t(
													e.direction === 'in' ? 'history.from' : 'history.to',
													{
														name: e.who.name,
													}
												)}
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
										{acts && (
											// Above the row's overlay, so each is its own tap target.
											<span className="relative z-20 ms-auto flex shrink-0 flex-wrap justify-end gap-2">
												{e.actions?.map((a, n) => (
													<Button
														key={a.label}
														size="sm"
														variant={n ? 'outline' : 'default'}
														aria-label={a.ariaLabel}
														onClick={a.onClick}
													>
														{a.label}
													</Button>
												))}
												{e.dismiss && (
													<Button
														size="icon-sm"
														variant="ghost"
														className="text-muted-foreground"
														aria-label={e.dismiss.ariaLabel}
														onClick={e.dismiss.onClick}
													>
														<XIcon aria-hidden />
													</Button>
												)}
											</span>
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
