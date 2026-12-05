// Cards over one SVG layer of lines, as in T3 Code's environments map (MIT):
// https://github.com/pingdotgg/t3code/blob/a42329e46c73b29c096d71fecf3b01113ada87c2/apps/web/src/components/settings/EnvironmentsMap.tsx
import {
	BrowserIcon,
	CaretDownIcon,
	CaretRightIcon,
	DesktopIcon,
	DeviceMobileIcon,
	DeviceTabletIcon,
	UsersIcon,
} from '@phosphor-icons/react'
import { useLayoutEffect, useRef, useState } from 'react'
import type { Contact, DeviceKind } from '@/core'
import { useTranslation } from '@/i18n'
import { cn } from '@/lib/utils'
import {
	CARD_H,
	CARD_W,
	type LinkState,
	layoutMap,
	type MapCard,
} from './devicesMap.logic'

const icons = {
	phone: DeviceMobileIcon,
	tablet: DeviceTabletIcon,
	computer: DesktopIcon,
	browser: BrowserIcon,
	person: UsersIcon,
} satisfies Record<DeviceKind | 'person', unknown>

/** Line styles that read without colour: solid, dashed, dotted. */
const dash: Record<LinkState, string | undefined> = {
	direct: undefined,
	relay: '7 5',
	offline: '1.5 5',
}

export function DevicesMap({
	me,
	contacts,
	onOpen,
	waiting,
	keeping,
	meHolds,
}: {
	me: { id: string; name: string; kind: DeviceKind; holds?: boolean }
	contacts: Contact[]
	/** Device ids a held send waits for. */
	waiting?: ReadonlySet<string>
	/** Holders keeping a copy of a send of mine. */
	keeping?: ReadonlySet<string>
	/** This device's badge, with its use: "Holds · 2.1 of 10 GB". */
	meHolds?: string
	onOpen: (contactId: string) => void
}) {
	const { t } = useTranslation()
	const box = useRef<HTMLDivElement>(null)
	const [width, setWidth] = useState(0)
	const [open, setOpen] = useState<ReadonlySet<string>>(new Set())

	useLayoutEffect(() => {
		const el = box.current
		if (!el) return
		const observer = new ResizeObserver(([entry]) =>
			setWidth(entry?.contentRect.width ?? 0)
		)
		observer.observe(el)
		return () => observer.disconnect()
	}, [])

	const layout = layoutMap({
		me,
		contacts,
		open,
		width: Math.max(width, CARD_W + 24),
		labels: { myDevices: t('contacts.myDevices') },
		waiting,
	})
	const toggle = (key: string) =>
		setOpen((now) => {
			const next = new Set(now)
			if (!next.delete(key)) next.add(key)
			return next
		})
	const linkLabel = (state: LinkState) => t(`devices.link.${state}`)

	return (
		<section aria-label={t('devices.mapLabel')} className="flex flex-col gap-3">
			<div ref={box} className="relative" style={{ height: layout.height }}>
				{width > 0 && (
					<>
						<svg
							aria-hidden
							className="pointer-events-none absolute inset-0 size-full overflow-visible text-muted-foreground"
						>
							{layout.lines.map((l) => (
								<polyline
									key={l.key}
									points={l.points.join(' ')}
									fill="none"
									stroke="currentColor"
									strokeWidth={1.5}
									strokeLinecap="round"
									strokeLinejoin="round"
									strokeDasharray={dash[l.state]}
									opacity={l.state === 'offline' ? 0.6 : 1}
								/>
							))}
						</svg>
						{layout.groups.map((g) => (
							<div
								key={g.key}
								className="absolute rounded-2xl border border-border bg-muted/40"
								style={{ left: g.x, top: g.y, width: g.w, height: g.h }}
							>
								{g.foldable ? (
									<button
										type="button"
										aria-expanded={g.open}
										onClick={() => toggle(g.key)}
										className="flex w-full items-center gap-1 rounded-t-2xl px-3 pt-2 text-left font-medium text-muted-foreground text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring"
									>
										{g.open ? (
											<CaretDownIcon aria-hidden />
										) : (
											<CaretRightIcon aria-hidden />
										)}
										<span className="truncate">{g.label}</span>
									</button>
								) : (
									<h2 className="px-3 pt-2 font-medium text-muted-foreground text-xs">
										{g.label}
									</h2>
								)}
							</div>
						))}
						{layout.cards.map((c) => (
							<Card
								key={c.key}
								card={c}
								linkLabel={linkLabel}
								meLabel={t('contacts.thisDevice')}
								holdsLabel={
									c.me && meHolds
										? meHolds
										: c.contactId && keeping?.has(c.contactId)
											? t('devices.holdsCopy')
											: t('devices.holds')
								}
								waitingLabel={t('devices.waiting')}
								countLabel={
									c.count != null ? t('devices.count', { count: c.count }) : ''
								}
								onClick={() => {
									if (c.kind === 'person') {
										toggle(c.key.slice('person:'.length))
									} else if (c.contactId) onOpen(c.contactId)
								}}
							/>
						))}
					</>
				)}
			</div>
			<ul
				aria-label={t('devices.legend')}
				className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground text-xs"
			>
				{(['direct', 'relay', 'offline'] as const).map((state) => (
					<li key={state} className="flex items-center gap-1.5">
						<svg aria-hidden width="28" height="6" className="overflow-visible">
							<line
								x1="1"
								y1="3"
								x2="27"
								y2="3"
								stroke="currentColor"
								strokeWidth={1.5}
								strokeLinecap="round"
								strokeDasharray={dash[state]}
							/>
						</svg>
						{linkLabel(state)}
					</li>
				))}
			</ul>
		</section>
	)
}

function Card({
	card,
	linkLabel,
	meLabel,
	holdsLabel,
	waitingLabel,
	countLabel,
	onClick,
}: {
	card: MapCard
	linkLabel: (s: LinkState) => string
	meLabel: string
	holdsLabel: string
	waitingLabel: string
	countLabel: string
	onClick: () => void
}) {
	const Icon = icons[card.kind]
	const status = card.me
		? meLabel
		: [card.count != null && countLabel, card.link && linkLabel(card.link)]
				.filter(Boolean)
				.join(' · ')
	const body = (
		<>
			{/* In the flow, above the icon: a long usage label never covers it. */}
			{card.holds && (
				<span className="mb-0.5 max-w-full truncate rounded-full bg-muted px-1.5 text-[10px] text-foreground">
					{holdsLabel}
				</span>
			)}
			<Icon
				aria-hidden
				className={cn('shrink-0', card.holds ? 'size-5' : 'size-6')}
			/>
			<span className="w-full truncate font-medium text-sm">{card.name}</span>
			<span className="w-full truncate text-muted-foreground text-xs">
				{status}
			</span>
			{card.waiting && (
				<span
					role="img"
					aria-label={waitingLabel}
					title={waitingLabel}
					className="absolute top-2 left-2 size-2 rounded-full bg-primary"
				/>
			)}
		</>
	)
	const className = cn(
		'absolute flex flex-col items-center justify-center gap-0.5 rounded-xl border border-border bg-background px-2 text-center',
		card.me && 'border-foreground/40',
		card.holds && 'gap-0'
	)
	const style = { left: card.x, top: card.y, width: CARD_W, height: CARD_H }
	if (card.me)
		return (
			<div className={className} style={style}>
				{body}
			</div>
		)
	return (
		<button
			type="button"
			onClick={onClick}
			aria-expanded={card.kind === 'person' ? false : undefined}
			className={cn(
				className,
				'outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring'
			)}
			style={style}
		>
			{body}
		</button>
	)
}
