import { CheckIcon, PlusIcon } from '@phosphor-icons/react'
import { motion, useReducedMotion } from 'motion/react'
import { ProgressCircle } from '@/components/charts/progress-circle'
import { cn } from '@/lib/utils'

export type Presence = 'online' | 'offline' | 'mine'

export interface Contact {
	name: string
	/** Device label shown under the name, e.g. "iPhone". */
	device?: string
	photo?: string
	presence?: Presence
}

// Warm, friendly fills picked by name so a face is stable without a photo.
const fills = [
	'bg-rose-200 text-rose-900',
	'bg-amber-200 text-amber-900',
	'bg-emerald-200 text-emerald-900',
	'bg-sky-200 text-sky-900',
	'bg-violet-200 text-violet-900',
	'bg-lime-200 text-lime-900',
]
const fillFor = (name: string) =>
	fills[[...name].reduce((n, c) => n + c.charCodeAt(0), 0) % fills.length]
const initials = (name: string) =>
	name
		.split(/\s+/)
		.map((w) => w[0])
		.join('')
		.slice(0, 2)
		.toUpperCase()

/** A contact's face. Selection is a check badge; transfer progress is a ring around the face. */
export function ContactFace({
	contact,
	size = 64,
	selected,
	progress,
	tone = 'default',
	showLabel = true,
}: {
	contact: Contact
	size?: number
	selected?: boolean
	/** 0–100 draws a ring; undefined draws none. */
	progress?: number
	tone?: 'default' | 'warning' | 'error' | 'success'
	showLabel?: boolean
}) {
	const reduce = useReducedMotion()
	const ring = progress !== undefined
	const ringColor = {
		default: 'var(--primary)',
		warning: 'var(--warning)',
		error: 'var(--destructive)',
		success: 'var(--success)',
	}[tone]
	const face = (
		<span
			className={cn(
				'relative grid shrink-0 place-items-center overflow-hidden rounded-full font-semibold',
				!contact.photo && fillFor(contact.name),
				contact.presence === 'offline' && 'opacity-60 grayscale'
			)}
			style={{
				width: size - (ring ? 10 : 0),
				height: size - (ring ? 10 : 0),
				fontSize: size * 0.32,
			}}
		>
			{contact.photo ? (
				<img src={contact.photo} alt="" className="size-full object-cover" />
			) : (
				initials(contact.name)
			)}
		</span>
	)
	return (
		<motion.span
			initial={reduce ? false : { scale: 0.8, opacity: 0 }}
			animate={{ scale: 1, opacity: 1 }}
			transition={{ type: 'spring', stiffness: 400, damping: 22 }}
			className="flex w-max flex-col items-center gap-1.5"
		>
			<span className="relative">
				{ring ? (
					<ProgressCircle
						value={progress}
						size={size}
						strokeWidth={3}
						color={ringColor}
						aria-label={`${contact.name}: ${progress}%`}
					>
						{face}
					</ProgressCircle>
				) : (
					face
				)}
				{selected && (
					<span className="absolute -right-0.5 -bottom-0.5 grid size-6 place-items-center rounded-full bg-primary text-primary-foreground ring-3 ring-background">
						<CheckIcon weight="bold" className="size-3.5" />
					</span>
				)}
				{!selected && contact.presence === 'online' && (
					<span className="absolute right-0.5 bottom-0.5 size-3 rounded-full bg-success ring-2 ring-background" />
				)}
			</span>
			{showLabel && (
				<span className="max-w-20 text-center leading-tight">
					<span className="block truncate font-medium text-xs">
						{contact.name}
					</span>
					{contact.device && (
						<span className="block truncate text-[11px] text-muted-foreground">
							{contact.device}
						</span>
					)}
				</span>
			)}
		</motion.span>
	)
}

/** The add tile that sits at the end of a face row. */
export function AddFace({
	label = 'Add',
	size = 64,
}: {
	label?: string
	size?: number
}) {
	return (
		<span className="flex w-max flex-col items-center gap-1.5">
			<span
				className="grid place-items-center rounded-full border-2 border-dashed text-muted-foreground"
				style={{ width: size, height: size }}
			>
				<PlusIcon className="size-5" />
			</span>
			<span className="font-medium text-muted-foreground text-xs">{label}</span>
		</span>
	)
}
