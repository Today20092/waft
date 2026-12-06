import {
	CheckIcon,
	DeviceMobileIcon,
	DeviceTabletIcon,
	GlobeSimpleIcon,
	LaptopIcon,
	MoonIcon,
	PlusIcon,
} from '@phosphor-icons/react'
import {
	AnimatePresence,
	motion,
	useReducedMotion,
	type Variants,
} from 'motion/react'
import { ProgressCircle } from '@/components/charts/progress-circle'
import { Sky } from '@/components/waftling/Waftling'
import { useTranslation } from '@/i18n'
import { hashOf, recipeFor } from '@/lib/faces'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { flatSVG } from '@/lib/waftling/flat'

export type Presence = 'online' | 'offline' | 'mine'

export interface Contact {
	name: string
	/** Device label shown under the name, e.g. "iPhone". */
	device?: string
	photo?: string
	/** Drawn instead of the pattern: one of my devices, by kind. */
	icon?: 'computer' | 'phone' | 'tablet' | 'browser'
	presence?: Presence
	/** Picks the colour and the pattern; defaults to the name. */
	seed?: string
	/** Tells two faces with the same name apart in a list; defaults to name and device. */
	id?: string
}

const deviceIcons = {
	computer: LaptopIcon,
	phone: DeviceMobileIcon,
	tablet: DeviceTabletIcon,
	browser: GlobeSimpleIcon,
}

// Warm fills behind my own devices' icons, picked by id so each stays the same.
const fills = [
	'bg-rose-200 text-rose-900',
	'bg-orange-200 text-orange-900',
	'bg-amber-200 text-amber-900',
	'bg-lime-200 text-lime-900',
	'bg-emerald-200 text-emerald-900',
	'bg-teal-200 text-teal-900',
	'bg-sky-200 text-sky-900',
	'bg-indigo-200 text-indigo-900',
	'bg-violet-200 text-violet-900',
	'bg-fuchsia-200 text-fuchsia-900',
]
const fillFor = (seed: string) => fills[hashOf(seed) % fills.length]

// Drawn once per device: a list re-renders often and the character never changes.
const characters = new Map<string, string>()
function characterUrl(seed: string) {
	let url = characters.get(seed)
	if (!url) {
		url = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(flatSVG(recipeFor(seed)))}`
		characters.set(seed, url)
	}
	return url
}

const reactions: Variants = {
	default: {},
	warning: {},
	// Keyframes, so a timed curve: springs only take two values.
	success: {
		scale: [1, 1.12, 1],
		transition: { duration: 0.5, times: [0, 0.35, 1], ease: 'easeInOut' },
	},
	error: {
		x: [0, -5, 5, -3, 3, 0],
		transition: { duration: 0.4, ease: 'easeOut' },
	},
}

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
	const { t } = useTranslation()
	const badge = Math.max(12, Math.round(size * 0.2))
	const Icon = contact.icon && deviceIcons[contact.icon]
	const ring = progress !== undefined
	const delivered = ring && tone === 'success'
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
				!contact.photo && Icon && fillFor(contact.seed ?? contact.name),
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
			) : Icon ? (
				<Icon
					weight="duotone"
					style={{ width: size * 0.45, height: size * 0.45 }}
				/>
			) : (
				<>
					<Sky sky={recipeFor(contact.seed ?? contact.name).sky} still />
					{/* Framed like the picture contacts get: a little low, so the extra on top shows. */}
					<img
						src={characterUrl(contact.seed ?? contact.name)}
						alt=""
						className="absolute top-[12%] left-[2%] w-[96%]"
					/>
				</>
			)}
		</span>
	)
	return (
		<motion.span
			initial={reduce ? false : { scale: 0.8, opacity: 0 }}
			animate={{ scale: 1, opacity: 1 }}
			transition={spring.bouncy}
			className="flex w-max flex-col items-center gap-1.5"
		>
			{/* One pulse when a delivery lands, a small shake when it fails. Labels, so only a change replays it. */}
			<motion.span
				className="relative"
				variants={reactions}
				initial={false}
				animate={ring ? tone : 'default'}
			>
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
				<AnimatePresence initial={false}>
					{(selected || delivered) && (
						<motion.span
							key={delivered ? 'delivered' : 'selected'}
							initial={{ scale: 0, rotate: -45 }}
							animate={{ scale: 1, rotate: 0 }}
							exit={{ scale: 0, opacity: 0 }}
							transition={spring.bouncy}
							className={cn(
								'absolute -right-0.5 -bottom-0.5 grid size-6 place-items-center rounded-full ring-3 ring-background',
								delivered
									? 'bg-success text-white'
									: 'bg-primary text-primary-foreground'
							)}
						>
							<CheckIcon weight="bold" className="size-3.5" />
						</motion.span>
					)}
				</AnimatePresence>
				{/* Presence is a dot, not a word: green when online, a moon when away. */}
				{!selected &&
					!delivered &&
					(contact.presence === 'online' || contact.presence === 'offline') && (
						<span
							className={cn(
								'absolute right-0 bottom-0 grid place-items-center rounded-full ring-2 ring-background',
								contact.presence === 'online'
									? 'bg-success'
									: 'bg-muted text-muted-foreground'
							)}
							style={{ width: badge, height: badge }}
						>
							{contact.presence === 'offline' && (
								<MoonIcon weight="fill" style={{ width: badge * 0.7 }} />
							)}
							<span className="sr-only">
								{t(
									contact.presence === 'online'
										? 'contacts.online'
										: 'contacts.offline'
								)}
							</span>
						</span>
					)}
			</motion.span>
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
