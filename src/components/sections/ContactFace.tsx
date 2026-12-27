import {
	CheckIcon,
	DeviceMobileIcon,
	DeviceTabletIcon,
	GlobeSimpleIcon,
	LaptopIcon,
	MoonIcon,
	PlusIcon,
} from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { lazy, Suspense, useEffect, useState } from 'react'
import { ProgressCircle } from '@/components/charts/progress-circle'
import { useTranslation } from '@/i18n'
import { hashOf } from '@/lib/faceSeed'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'

// Paired devices already carry their own picture. Only a placeholder needs the catalog.
const Placeholder = lazy(async () => {
	const { animalFor } = await import('@/lib/animals')
	return {
		default: ({ seed }: { seed: string }) => (
			<img
				src={animalFor(seed).url}
				alt=""
				className="size-full object-contain"
			/>
		),
	}
})

export type Presence = 'online' | 'offline' | 'mine'

export interface Contact {
	name: string
	/** Device label shown under the name, e.g. "iPhone". */
	device?: string
	photo?: string
	/** Drawn instead of the animal: one of my devices, by kind. */
	icon?: 'computer' | 'phone' | 'tablet' | 'browser'
	presence?: Presence
	/** Picks the colour or animal; defaults to the name. */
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
	const { t } = useTranslation()
	const badge = Math.max(10, Math.round(size * 0.2))
	const Icon = contact.icon && deviceIcons[contact.icon]
	// Keep transparent WebP portraits intact. The photo cropper saves circular JPEG crops.
	const contain = contact.photo
		? contact.photo.startsWith('data:image/webp;')
		: !Icon
	const ring = progress !== undefined
	const delivered = ring && tone === 'success'
	const ringColor = {
		default: 'var(--primary)',
		warning: 'var(--warning)',
		error: 'var(--destructive)',
		success: 'var(--success)',
	}[tone]
	const face = (
		<motion.span
			// Its file landed: one small squash, as the check pops in.
			initial={false}
			animate={{ scale: delivered ? [0.88, 1] : 1 }}
			transition={spring.bouncy}
			className={cn(
				'relative grid shrink-0 place-items-center rounded-full font-semibold',
				!contain && 'overflow-hidden',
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
				<img
					src={contact.photo}
					alt=""
					className={cn(
						'size-full',
						contain ? 'object-contain' : 'object-cover'
					)}
				/>
			) : Icon ? (
				<Icon
					weight="duotone"
					style={{ width: size * 0.45, height: size * 0.45 }}
				/>
			) : (
				<Suspense fallback={null}>
					<Placeholder seed={contact.seed ?? contact.id ?? contact.name} />
				</Suspense>
			)}
		</motion.span>
	)
	return (
		<span className="flex w-max flex-col items-center gap-1.5">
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
				<AnimatePresence initial={false}>
					{(selected || delivered) && (
						<motion.span
							key={delivered ? 'delivered' : 'selected'}
							initial={{ scale: 0, rotate: -45 }}
							animate={{ scale: 1, rotate: 0 }}
							exit={{ scale: 0, opacity: 0 }}
							transition={spring.bouncy}
							className={cn(
								'absolute grid place-items-center rounded-full ring-background',
								size < 48
									? '-right-1 -bottom-0.5 size-3 ring-1'
									: '-right-0.5 -bottom-0.5 size-5 ring-2',
								delivered
									? 'bg-success text-white'
									: 'bg-primary text-primary-foreground'
							)}
						>
							<CheckIcon weight="bold" className="size-3/5" />
						</motion.span>
					)}
				</AnimatePresence>
				{/* Presence is a dot, not a word: green when online, a moon when away. */}
				{!selected &&
					!delivered &&
					(contact.presence === 'online' || contact.presence === 'offline') && (
						<span
							className={cn(
								'absolute grid place-items-center rounded-full ring-background',
								size < 48
									? '-right-0.5 bottom-0 ring-1'
									: 'right-0 bottom-0 ring-2',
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
		</span>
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

/**
 * A face shown when its moment is already over (a file arrived, a device
 * paired). It plays the moment once it is on screen, so the check lands with
 * the sound, where a plain face would appear already finished.
 */
export function LandedFace({
	ring,
	...face
}: {
	contact: Contact
	size?: number
	showLabel?: boolean
	/** Something arrived: a ring closes in green around the face as the check lands. */
	ring?: boolean
}) {
	const [landed, setLanded] = useState(false)
	useEffect(() => setLanded(true), [])
	return ring ? (
		<ContactFace
			{...face}
			progress={landed ? 100 : 0}
			tone={landed ? 'success' : 'default'}
		/>
	) : (
		<ContactFace {...face} selected={landed} />
	)
}
