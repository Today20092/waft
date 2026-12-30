import { AnimatePresence, motion } from 'motion/react'
import { cn } from '@/lib/utils'
import { AddFace, type Contact, ContactFace } from './ContactFace'

const tile =
	'grid h-full min-h-30.5 w-full place-items-center rounded-[1.25rem] bg-muted/60 py-2.5 outline-none hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring aria-pressed:bg-primary/15 aria-pressed:ring-2 aria-pressed:ring-primary aria-pressed:ring-inset'
export function FaceRow({
	label,
	contacts,
	selected = [],
	add,
	large,
	onSelect,
	onAdd,
}: {
	label?: string
	contacts: Contact[]
	selected?: string[]
	add?: string
	/** The faces are what the screen asks about: fewer in a row, and bigger. */
	large?: boolean
	onSelect?: (index: number) => void
	onAdd?: () => void
}) {
	return (
		<section className="flex flex-col gap-3">
			{label && <h2 className="font-bold tracking-tight">{label}</h2>}
			<ul
				className={cn(
					'grid grid-cols-3 gap-2',
					contacts.length + (add ? 1 : 0) >= 4 &&
						(large ? '@min-[30rem]:grid-cols-4' : '@min-[22rem]:grid-cols-4')
				)}
			>
				{/* Still when the row first shows: only a face that comes, goes or
				    moves later is news. */}
				<AnimatePresence mode="popLayout" initial={false}>
					{contacts.map((c, i) => {
						const key = c.id ?? c.name + (c.device ?? '')
						const isSelected = selected.includes(key)
						return (
							<motion.li
								key={key}
								layout
								initial={{ opacity: 0, scale: 0.9 }}
								animate={{ opacity: 1, scale: 1 }}
								exit={{ opacity: 0, scale: 0.9 }}
							>
								<button
									type="button"
									data-press
									aria-pressed={isSelected}
									onClick={() => onSelect?.(i)}
									className={tile}
								>
									<span className="flex w-full min-w-0 flex-col items-center gap-1.5">
										<ContactFace
											contact={c}
											size={large ? 80 : undefined}
											selected={isSelected}
											showLabel={false}
										/>
										<span className="w-full px-1 leading-tight">
											<span className="block truncate font-semibold text-sm">
												{c.name}
											</span>
											{c.device && (
												<span className="block truncate text-muted-foreground text-xs">
													{c.device}
												</span>
											)}
										</span>
									</span>
								</button>
							</motion.li>
						)
					})}
					{add && (
						<motion.li key="add" layout>
							<button type="button" data-press onClick={onAdd} className={tile}>
								<AddFace label={add} size={large ? 80 : undefined} />
							</button>
						</motion.li>
					)}
				</AnimatePresence>
			</ul>
		</section>
	)
}
