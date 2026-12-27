import { CaretRightIcon } from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import type { ReactNode } from 'react'
import { cascade } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

export interface ContactRow {
	/** React key when one contact has several rows (e.g. Outbox sends). */
	id?: string
	contact: Contact
	status: string
	tone?: 'muted' | 'success' | 'warning' | 'error'
	badge?: string
	trailing?: ReactNode
	onClick?: () => void
}

const toneText = {
	muted: 'text-muted-foreground',
	success: 'text-success-foreground',
	warning: 'text-warning-foreground',
	error: 'text-destructive-foreground',
}

/** A titled list of contacts or own devices. No boxes: rows separated by space; a row with onClick is one button, and any trailing action sits beside it. */
export function ContactList({
	label,
	rows,
	action,
	empty,
}: {
	label?: string
	rows: ContactRow[]
	action?: ReactNode
	/** Shown instead of the list when there are no rows. */
	empty?: ReactNode
}) {
	return (
		<section className="flex flex-col gap-1">
			{(label || action) && (
				<div className="flex items-center justify-between">
					{label && <h2 className="font-semibold text-sm">{label}</h2>}
					{action}
				</div>
			)}
			{rows.length === 0 && empty && (
				<p className="text-muted-foreground text-sm">{empty}</p>
			)}
			<ul className="relative -mx-2 flex flex-col">
				{/* Rows cascade in; added or removed rows slide the others into place. */}
				<AnimatePresence mode="popLayout">
					{rows.map(
						(
							{ id, contact, status, tone = 'muted', badge, trailing, onClick },
							i
						) => {
							const body = (
								<>
									<ContactFace contact={contact} size={44} showLabel={false} />
									<span className="min-w-0 flex-1">
										<span className="flex items-center gap-1.5 truncate font-medium text-sm">
											{contact.name}
											{contact.device && (
												<span className="text-muted-foreground">
													<span aria-hidden="true">· </span>
													{contact.device}
												</span>
											)}
											{badge && (
												<span className="rounded-full bg-muted px-1.5 py-0.5 font-normal text-[10px] text-muted-foreground">
													{badge}
												</span>
											)}
										</span>
										{status && (
											<span
												className={cn('block truncate text-xs', toneText[tone])}
											>
												{status}
											</span>
										)}
									</span>
									{onClick && trailing === undefined && (
										<CaretRightIcon className="size-4 text-muted-foreground" />
									)}
								</>
							)
							const rowClass =
								'flex min-w-0 flex-1 items-center gap-3 rounded-2xl px-2 py-2 text-left'
							// A trailing action sits beside the row button, never inside it.
							return (
								<motion.li
									key={id ?? contact.id ?? contact.name + contact.device}
									layout
									initial={{ opacity: 0, y: 8 }}
									animate={{
										opacity: 1,
										y: 0,
										transition: cascade(i),
									}}
									exit={{ opacity: 0, scale: 0.96 }}
									className="flex items-center gap-2"
								>
									{onClick ? (
										<button
											type="button"
											onClick={onClick}
											className={cn(
												rowClass,
												'transition-colors hover:bg-muted/60 active:bg-muted'
											)}
										>
											{body}
										</button>
									) : (
										<div className={rowClass}>{body}</div>
									)}
									{trailing && <div className="shrink-0 pe-2">{trailing}</div>}
								</motion.li>
							)
						}
					)}
				</AnimatePresence>
			</ul>
		</section>
	)
}
