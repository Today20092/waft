import { motion } from 'motion/react'
import { SlidingNumber } from '@/components/motion/sliding-number'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'

export interface Recipient {
	contact: Contact
	/** 0–100 */
	value: number
	status: string
	/** Secondary line, e.g. why a transfer is slow and what to try. */
	hint?: string
	tone?: 'default' | 'warning' | 'error' | 'success'
}

const toneText = {
	default: 'text-muted-foreground',
	warning: 'text-warning-foreground',
	error: 'text-destructive-foreground',
	success: 'text-success-foreground',
}

/** One row per recipient: face with a progress ring, rolling percent, what's happening. */
export function RecipientProgress({ recipients }: { recipients: Recipient[] }) {
	return (
		<ul className="flex flex-col gap-3">
			{recipients.map((r, i) => (
				<motion.li
					key={r.contact.name + r.contact.device}
					// Rows arrive one after another, so the eye can follow them down.
					initial={{ opacity: 0, y: 12 }}
					animate={{ opacity: 1, y: 0 }}
					transition={{ delay: i * 0.05 }}
					className="flex items-center gap-3"
				>
					<ContactFace
						contact={r.contact}
						size={52}
						progress={r.value}
						tone={r.tone}
						showLabel={false}
					/>
					<div className="min-w-0 flex-1">
						<div className="truncate font-medium text-sm">
							{r.contact.name}
							{r.contact.device && (
								<span className="text-muted-foreground">
									{' '}
									· {r.contact.device}
								</span>
							)}
						</div>
						{/* Keyed by text: each new status rises in, so the change is noticed. */}
						<motion.div
							key={r.status}
							initial={{ opacity: 0, y: 4 }}
							animate={{ opacity: 1, y: 0 }}
							className={cn('truncate text-xs', toneText[r.tone ?? 'default'])}
						>
							{r.status}
						</motion.div>
						{r.hint && (
							<p className="text-muted-foreground text-xs">{r.hint}</p>
						)}
					</div>
					<span className="flex items-baseline font-semibold text-lg tabular-nums">
						<SlidingNumber value={r.value} />
						<span className="text-muted-foreground text-xs">%</span>
					</span>
				</motion.li>
			))}
		</ul>
	)
}
