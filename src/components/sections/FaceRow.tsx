import { AddFace, type Contact, ContactFace } from './ContactFace'

/** Who to send to: tap faces to pick one or more. Scrolls sideways, ends with an add tile. */
export function FaceRow({
	label,
	contacts,
	selected = [],
	add,
	onSelect,
	onAdd,
}: {
	label?: string
	contacts: Contact[]
	selected?: string[]
	add?: string
	onSelect?: (index: number) => void
	onAdd?: () => void
}) {
	return (
		<section className="flex flex-col gap-3">
			{label && <h2 className="font-semibold text-sm">{label}</h2>}
			<ul className="-mx-4 flex gap-4 overflow-x-auto px-4 pb-1 @3xl:mx-0 @3xl:flex-wrap @3xl:px-0">
				{contacts.map((c, i) => {
					const key = c.name + (c.device ?? '')
					const isSelected = selected.includes(key) || selected.includes(c.name)
					return (
						<li key={key}>
							<button
								type="button"
								aria-pressed={isSelected}
								onClick={() => onSelect?.(i)}
								className="rounded-full outline-none transition-[scale] duration-500 ease-spring focus-visible:ring-2 focus-visible:ring-ring motion-safe:active:scale-95 motion-safe:active:duration-100 motion-safe:active:ease-out"
							>
								<ContactFace contact={c} selected={isSelected} />
							</button>
						</li>
					)
				})}
				{add && (
					<li>
						<button
							type="button"
							onClick={onAdd}
							className="rounded-full transition-[scale] duration-500 ease-spring motion-safe:active:scale-95 motion-safe:active:duration-100 motion-safe:active:ease-out"
						>
							<AddFace label={add} />
						</button>
					</li>
				)}
			</ul>
		</section>
	)
}
