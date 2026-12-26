import type { Contact } from '@/core'
import { toFace } from '@/lib/format'
import { ContactFace } from './ContactFace'

export function ContactGrid({
	contacts,
	selected,
	onSelect,
}: {
	contacts: Contact[]
	selected?: string
	onSelect: (id: string) => void
}) {
	return (
		<ul className="grid max-h-80 grid-cols-[repeat(auto-fill,minmax(5.5rem,1fr))] gap-2 overflow-y-auto @min-[24rem]:grid-cols-3">
			{contacts.map((contact) => (
				<li key={contact.id}>
					<button
						type="button"
						className="grid size-full place-items-center rounded-2xl bg-muted/60 py-3.5 hover:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-4 focus-visible:outline-ring aria-pressed:bg-primary/15 aria-pressed:inset-ring-2 aria-pressed:inset-ring-primary [&_.truncate:first-child]:font-semibold [&_.truncate:first-child]:text-sm"
						aria-pressed={
							selected === undefined ? undefined : selected === contact.id
						}
						onClick={() => onSelect(contact.id)}
					>
						<ContactFace
							contact={toFace(contact)}
							size={selected === undefined ? 54 : 66}
						/>
					</button>
				</li>
			))}
		</ul>
	)
}
