import {
	CaretRightIcon,
	InfoIcon,
	PackageIcon,
	XIcon,
} from '@phosphor-icons/react'
import { useReducedMotion } from 'motion/react'
import { useId, useLayoutEffect, useRef, useState } from 'react'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactGrid } from '@/components/sections/ContactGrid'
import { ContactList } from '@/components/sections/ContactList'
import { Button } from '@/components/ui/button'
import type { Contact, DeviceKind, OutboxEntry } from '@/core'
import { useTranslation } from '@/i18n'
import { formatFileSize, olderVersion, timeAgo, toFace } from '@/lib/format'
import { cn } from '@/lib/utils'
import {
	ARC,
	type LinkState,
	layoutOrbit,
	NODE,
	type OrbitLayout,
	type OrbitNode,
} from './devicesMap.logic'
import { namesOf } from './HandToHolder'
import { type RouteStop, SendRoute } from './SendRoute'

/** Line styles that read without colour: solid, dashed, dotted. */
const dash: Record<LinkState, string | undefined> = {
	direct: undefined,
	relay: '6 4',
	offline: '1.5 4',
}

type Held = OutboxEntry & { state: { kind: 'held' } }
const isHeld = (s: OutboxEntry): s is Held => s.state.kind === 'held'
/** Every holder keeping a held send: its first, and a second copy's. */
const holdersOf = (s: Held) => [
	s.state.holder,
	...(s.state.copies ?? []).map((c) => c.holder),
]

/**
 * This device in the middle, every other device or person on a ring by how it
 * is linked, and the route of each held send: from here, to the holder
 * keeping it, to who it waits for.
 */
export function DevicesMap({
	me,
	contacts,
	sends = [],
	waiting,
	keeping,
	meHolds,
	onOpen,
	onSend,
	onCancel,
	initialSelected,
	initialRoute,
}: {
	me: { id: string; name: string; kind: DeviceKind; photo?: string }
	contacts: Contact[]
	/** The sends waiting in the Outbox: held ones get a route. A standby copy
	 * beside a direct offer is none of them (ADR 0013). */
	sends?: OutboxEntry[]
	/** Device ids a held send waits for. */
	waiting?: ReadonlySet<string>
	/** Holders keeping a copy of a send of mine. */
	keeping?: ReadonlySet<string>
	/** This device's holding, with its use: "Keeps sends · 2.1 of 10 GB". */
	meHolds?: string
	onOpen: (contactId: string) => void
	onSend?: (contactId: string) => void
	onCancel?: (sendId: string) => void
	/** The gallery opens a state directly. */
	initialSelected?: string
	initialRoute?: string
}) {
	const { t } = useTranslation()
	const reduce = useReducedMotion()
	const box = useRef<HTMLDivElement>(null)
	const details = useRef<HTMLElement>(null)
	const arrow = useId()
	const [width, setWidth] = useState(0)
	const [selected, setSelected] = useState(initialSelected ?? null)
	const [routeId, setRouteId] = useState(initialRoute ?? null)
	const [showMore, setShowMore] = useState(false)

	useLayoutEffect(() => {
		const el = box.current
		if (!el) return
		const observer = new ResizeObserver(([entry]) =>
			setWidth(entry?.contentRect.width ?? 0)
		)
		observer.observe(el)
		return () => observer.disconnect()
	}, [])

	const layout = layoutOrbit({
		contacts,
		width: Math.max(width, 280),
		waiting,
		keeping,
	})
	const held = sends.filter(isHeld)
	const route = held.find((s) => s.id === routeId)
	const all = [...layout.nodes, ...layout.hidden]
	const mine = all.filter((n) => !n.person).map((n) => n.contact)
	const node = all.find((n) => n.key === selected)
	// Selecting a tile replaces the grid, including its focused button.
	useLayoutEffect(() => {
		if (selected) details.current?.focus()
	}, [selected])
	const older = node && olderVersion(node.contact)
	const keyOf = (id: string) => layout.nodeOf.get(id)
	const nameOf = (id: string) =>
		contacts.find((c) => c.id === id)?.name ?? t('sender.unfinished.noDevice')
	const what = (s: OutboxEntry) =>
		s.items.length === 1
			? (s.items[0]?.name ?? '')
			: t('sendScreen.items', { count: s.items.length })
	// What is lit: a send's route, or one tapped node; the rest fades.
	const lit = route
		? new Set([...holdersOf(route).map(keyOf), keyOf(route.contact)])
		: null

	const short = (n: OrbitNode) =>
		n.link === 'offline' && n.contact.lastSeenMs
			? timeAgo(n.contact.lastSeenMs)
			: t(`devices.link.${n.link}`)
	const full = (n: OrbitNode) =>
		n.link === 'offline'
			? n.contact.lastSeenMs
				? t('devices.seen', { ago: timeAgo(n.contact.lastSeenMs) })
				: t('devices.link.offline')
			: t('devices.connected', { link: t(`devices.link.${n.link}`) })
	// A send this desktop holds waits for it; my own held sends show as routes.
	const waitsHere = (n: OrbitNode) =>
		n.waiting && !held.some((s) => keyOf(s.contact) === n.key)
	const keptBy = (n: OrbitNode) =>
		held.filter((s) => holdersOf(s).some((h) => keyOf(h) === n.key))

	const openRoute = (id: string) => {
		setSelected(null)
		setRouteId(id)
	}

	return (
		<section aria-label={t('devices.mapLabel')} className="flex flex-col gap-3">
			{!route &&
				held.map((s) => (
					<button
						key={s.id}
						type="button"
						onClick={() => openRoute(s.id)}
						className="flex items-center gap-3 rounded-2xl border border-primary/40 bg-card p-3 text-left outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
					>
						<PackageIcon aria-hidden className="size-5 shrink-0 text-primary" />
						<span className="flex min-w-0 flex-1 flex-col">
							<span className="truncate text-sm">
								{t('devices.onTheWay', { name: nameOf(s.contact) })}
							</span>
							<span className="truncate text-muted-foreground text-xs">
								{what(s)} ·{' '}
								{t('devices.keptOn', {
									holder: namesOf(
										[
											s.state.holderName,
											...(s.state.copies ?? []).map((c) => c.holderName),
										],
										t
									),
								})}{' '}
								· {t('devices.showRoute')}
							</span>
						</span>
						<CaretRightIcon aria-hidden className="text-muted-foreground" />
					</button>
				))}

			<div className="rounded-3xl bg-muted/60 px-1 py-3">
				<div ref={box} className="relative" style={{ height: layout.height }}>
					{width > 0 && (
						<>
							<Lines
								layout={layout}
								held={held}
								route={route}
								selected={selected}
								lit={lit}
								arrow={arrow}
								animate={!reduce}
							/>
							<div
								className="absolute flex -translate-x-1/2 -translate-y-1/2 flex-col items-center"
								style={{ left: layout.cx, top: layout.cy }}
							>
								<span className="rounded-full p-1 ring-1 ring-foreground/30">
									<ContactFace
										contact={{
											name: me.name,
											icon: me.kind,
											photo: me.photo,
											presence: 'mine',
											seed: me.id,
										}}
										size={48}
										showLabel={false}
									/>
								</span>
								<span className="sr-only">
									{me.name}, {t('contacts.thisDevice')}
								</span>
							</div>
							<ul className="contents">
								{layout.nodes.map((n) => (
									<li
										key={n.key}
										className="absolute -translate-x-1/2"
										style={{ left: n.x, top: n.y - NODE / 2 }}
									>
										<button
											type="button"
											aria-pressed={selected === n.key}
											aria-label={[
												n.contact.name,
												full(n),
												n.holds && t('devices.holdsSends'),
												waitsHere(n) && t('devices.waitingHere'),
											]
												.filter(Boolean)
												.join(', ')}
											onClick={() => {
												setRouteId(null)
												setSelected(n.key)
											}}
											className={cn(
												'flex w-22 flex-col items-center gap-1 rounded-xl outline-none transition-opacity focus-visible:ring-2 focus-visible:ring-ring',
												lit && !lit.has(n.key) && 'opacity-35'
											)}
										>
											<span
												className={cn(
													'relative rounded-full',
													(lit?.has(n.key) || selected === n.key) &&
														'ring-2 ring-primary ring-offset-2 ring-offset-background'
												)}
											>
												<ContactFace
													contact={{
														...toFace(n.contact),
														presence: undefined,
													}}
													size={NODE}
													showLabel={false}
												/>
												{n.holds && (
													<span className="absolute -top-1 -right-1 grid size-4 place-items-center rounded-full bg-primary text-primary-foreground ring-2 ring-background">
														<PackageIcon
															aria-hidden
															weight="bold"
															className="size-2.5"
														/>
													</span>
												)}
												{waitsHere(n) && (
													<span
														aria-hidden
														className="absolute -top-0.5 -left-0.5 size-2.5 rounded-full bg-primary ring-2 ring-background"
													/>
												)}
											</span>
											<span className="w-full text-center leading-tight">
												<span className="block truncate text-xs">
													{n.contact.name}
												</span>
												<span className="block truncate text-[10px] text-muted-foreground">
													{short(n)}
												</span>
											</span>
										</button>
									</li>
								))}
							</ul>
						</>
					)}
				</div>
			</div>
			{!node && !route && mine.length > 0 && (
				<section className="flex flex-col gap-3 pt-2">
					<h2 className="font-bold">{t('contacts.myDevices')}</h2>
					<ContactGrid contacts={mine} onSelect={setSelected} />
				</section>
			)}
			{meHolds && (
				<p className="flex items-center justify-center gap-1.5 text-muted-foreground text-xs">
					<PackageIcon aria-hidden className="text-primary" />
					{t('devices.thisKeeps', { usage: meHolds })}
				</p>
			)}

			{route && (
				<RouteCard
					send={route}
					what={what(route)}
					name={nameOf(route.contact)}
					target={all.find((n) => n.key === keyOf(route.contact))}
					onClose={() => setRouteId(null)}
					onCancel={
						onCancel &&
						(() => {
							setRouteId(null)
							onCancel(route.id)
						})
					}
				/>
			)}

			{layout.hidden.length > 0 && (
				<div className="flex flex-col items-center gap-2">
					<Button
						size="sm"
						variant="outline"
						className="rounded-full"
						aria-expanded={showMore}
						onClick={() => setShowMore((v) => !v)}
					>
						{showMore
							? t('devices.fewer')
							: t('devices.more', { count: layout.hidden.length })}
					</Button>
					{showMore && (
						<div className="w-full">
							<ContactList
								rows={layout.hidden.map((n) => ({
									id: n.key,
									contact: toFace(n.contact),
									status: full(n),
									onClick: () => setSelected(n.key),
								}))}
							/>
						</div>
					)}
				</div>
			)}

			{node && !route && (
				<section
					ref={details}
					tabIndex={-1}
					aria-label={node.contact.name}
					className="flex flex-col gap-3 rounded-2xl border border-border bg-muted/60 p-3 focus-visible:outline-2 focus-visible:outline-ring"
				>
					<div className="flex items-start gap-3">
						<ContactFace
							contact={{ ...toFace(node.contact), presence: undefined }}
							size={36}
							showLabel={false}
						/>
						<div className="min-w-0 flex-1">
							<p className="truncate font-semibold">{node.contact.name}</p>
							<p className="text-muted-foreground text-xs">
								{full(node)}
								{node.count && node.count > 1
									? ` · ${t('devices.count', { count: node.count })}`
									: ''}
							</p>
						</div>
						<Button
							size="icon-sm"
							variant="ghost"
							aria-label={t('devices.closeDevice')}
							onClick={() => setSelected(null)}
						>
							<XIcon />
						</Button>
					</div>
					{node.holds && (
						<p className="flex items-center gap-2 text-sm">
							<PackageIcon aria-hidden className="text-primary" />
							{t('devices.holdsSends')}
						</p>
					)}
					{waitsHere(node) && (
						<p className="flex items-center gap-2 text-sm">
							<span
								aria-hidden
								className="size-2.5 shrink-0 rounded-full bg-primary"
							/>
							{t('devices.waitingHere')}
						</p>
					)}
					{older && (
						<p className="flex items-start gap-2 text-muted-foreground text-sm">
							<InfoIcon aria-hidden className="mt-0.5 shrink-0" />
							<span>
								{older} {t('contacts.olderUpdate')}
							</span>
						</p>
					)}
					{keptBy(node).map((s) => (
						<button
							key={s.id}
							type="button"
							onClick={() => openRoute(s.id)}
							className="flex items-center justify-between gap-2 rounded-xl bg-primary/10 px-3 py-2 text-left text-primary text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
						>
							<span className="truncate">
								{t('devices.keeping', {
									what: what(s),
									name: nameOf(s.contact),
								})}
							</span>
							<span className="shrink-0 text-xs">{t('devices.showRoute')}</span>
						</button>
					))}
					<div className="flex gap-2 *:rounded-full">
						{onSend && (
							<Button
								className="flex-1"
								onClick={() => onSend(node.contact.id)}
							>
								{t('devices.send')}
							</Button>
						)}
						<Button
							variant="secondary"
							className={onSend ? undefined : 'flex-1'}
							onClick={() => onOpen(node.contact.id)}
						>
							{t('devices.details')}
						</Button>
					</div>
				</section>
			)}
		</section>
	)
}

/** Rings, the line to each node, and each held send's arrow from its holder. */
function Lines({
	layout,
	held,
	route,
	selected,
	lit,
	arrow,
	animate,
}: {
	layout: OrbitLayout
	held: Held[]
	route?: Held
	selected: string | null
	lit: Set<string | undefined> | null
	arrow: string
	animate: boolean
}) {
	const { cx, cy, squash, rings, nodes, nodeOf } = layout
	const outer = rings[rings.length - 1]?.r ?? 0
	const at = (id: string) => nodes.find((n) => n.key === nodeOf.get(id))
	const holderKeys = new Set(
		route ? holdersOf(route).map((h) => nodeOf.get(h)) : []
	)
	return (
		<svg
			aria-hidden
			className="pointer-events-none absolute inset-0 size-full overflow-visible text-muted-foreground"
		>
			<defs>
				<marker
					id={arrow}
					viewBox="0 0 10 10"
					refX="6"
					refY="5"
					markerWidth="7"
					markerHeight="7"
					orient="auto"
				>
					<path
						d="M1 1L8 5L1 9"
						fill="none"
						strokeWidth={1.6}
						strokeLinecap="round"
						style={{ stroke: 'var(--primary)' }}
					/>
				</marker>
			</defs>
			{rings.map((r) => (
				<ellipse
					key={r.state}
					cx={cx}
					cy={cy}
					rx={r.r}
					ry={r.r * squash}
					fill="none"
					stroke="currentColor"
					strokeDasharray={dash[r.state]}
					opacity={0.2}
				/>
			))}
			{nodes.map((n) => {
				const holds = holderKeys.has(n.key)
				const hot = n.key === selected || holds
				return (
					<line
						key={n.key}
						x1={cx}
						y1={cy}
						x2={n.x}
						y2={n.y}
						stroke={hot ? 'var(--primary)' : 'currentColor'}
						strokeWidth={hot ? 2.5 : 1.5}
						strokeLinecap="round"
						strokeDasharray={holds ? undefined : dash[n.link]}
						opacity={
							lit && !hot
								? 0.15
								: selected && !hot
									? 0.15
									: n.link === 'offline'
										? 0.6
										: 1
						}
					/>
				)
			})}
			{/* One arc from each holder keeping it: two when it's kept twice. */}
			{held.flatMap((s) =>
				holdersOf(s).map((holder) => {
					const from = at(holder)
					const to = at(s.contact)
					if (!from || !to || from === to) return null
					const d = routePath([cx, cy], squash, outer, from, to)
					const mine = route?.id === s.id
					const faded =
						(route && !mine) ||
						(selected && selected !== from.key && selected !== to.key)
					return (
						<path
							key={`${s.id}-${holder}`}
							d={d}
							fill="none"
							strokeLinejoin="round"
							strokeWidth={mine ? 2.5 : 1.5}
							strokeDasharray={mine ? '6 5' : '4 4'}
							markerEnd={`url(#${arrow})`}
							opacity={faded ? 0.25 : 1}
							style={{ stroke: 'var(--primary)' }}
						>
							{/* A few seconds of flow, then still: no pause button needed (WCAG 2.2.2). */}
							{mine && animate && (
								<animate
									attributeName="stroke-dashoffset"
									from="22"
									to="0"
									dur="1s"
									repeatCount="4"
								/>
							)}
						</path>
					)
				})
			)}
			{route &&
				animate &&
				(() => {
					const h = at(route.state.holder)
					if (!h) return null
					return (
						<circle r={4} style={{ fill: 'var(--primary)' }} opacity={0}>
							<animateMotion
								dur="1.3s"
								repeatCount="3"
								path={`M${cx} ${cy} L${h.x} ${h.y}`}
							/>
							<animate
								attributeName="opacity"
								values="0;1;1;0"
								dur="1.3s"
								repeatCount="3"
							/>
						</circle>
					)
				})()}
		</svg>
	)
}

/**
 * A held send's route from its holder to who it waits for: out past the outer
 * ring, around it the short way, then in. It never crosses another node.
 */
export function routePath(
	[cx, cy]: [number, number],
	squash: number,
	outer: number,
	a: { x: number; y: number },
	b: { x: number; y: number }
): string {
	const polar = (p: { x: number; y: number }) => {
		const dx = p.x - cx
		const dy = (p.y - cy) / squash
		return { r: Math.hypot(dx, dy), t: Math.atan2(dy, dx) }
	}
	const pt = (r: number, t: number) =>
		`${Math.round(cx + r * Math.cos(t))} ${Math.round(cy + r * squash * Math.sin(t))}`
	const from = polar(a)
	const to = polar(b)
	const clear = NODE / 2 + 6
	const ring = outer + ARC
	let turn = to.t - from.t
	while (turn > Math.PI) turn -= 2 * Math.PI
	while (turn <= -Math.PI) turn += 2 * Math.PI
	// Below a face its label hangs; the route leaves from under it.
	const below = Math.sin(from.t) > 0.3 ? 30 : 0
	return [
		`M${pt(Math.min(ring - 6, from.r + clear + below), from.t)}`,
		`L${pt(ring, from.t)}`,
		`A${Math.round(ring)} ${Math.round(ring * squash)} 0 0 ${turn > 0 ? 1 : 0} ${pt(ring, to.t)}`,
		`L${pt(Math.min(ring, to.r + clear), to.t)}`,
	].join(' ')
}

/** A held send's steps: sent from here, kept on the holder, waiting for them. */
function RouteCard({
	send,
	what,
	name,
	target,
	onClose,
	onCancel,
}: {
	send: Held
	what: string
	name: string
	target?: OrbitNode
	onClose: () => void
	onCancel?: () => void
}) {
	const { t } = useTranslation()
	const size = send.items.reduce((sum, i) => sum + i.size, 0)
	const other = send.state.copies?.[0]
	const steps: RouteStop[] = [
		{
			key: 'sent',
			at: 'passed',
			name: t('devices.route.sent'),
			note: t('devices.route.here'),
		},
		{
			key: 'kept',
			at: 'now',
			name: t('devices.route.kept'),
			note: t('devices.route.on', { holder: send.state.holderName }),
		},
		{
			key: 'target',
			at: 'ahead',
			name,
			note:
				target?.link === 'offline'
					? target.contact.lastSeenMs
						? timeAgo(target.contact.lastSeenMs)
						: t('devices.link.offline')
					: t('devices.route.soon'),
		},
	]
	return (
		<section
			aria-label={t('devices.route.label', { what })}
			className="flex flex-col gap-3 rounded-2xl border border-primary/40 bg-card p-3"
		>
			<div className="flex items-start gap-2">
				<div className="min-w-0 flex-1">
					<p className="truncate font-semibold text-sm">
						{t('devices.route.title', { what, name })}
					</p>
					<p className="text-muted-foreground text-xs">
						{formatFileSize(size)} ·{' '}
						{t('devices.route.sentAgo', { ago: timeAgo(send.createdAtMs) })}
					</p>
				</div>
				<Button
					size="icon-sm"
					variant="ghost"
					aria-label={t('devices.route.close')}
					onClick={onClose}
				>
					<XIcon />
				</Button>
			</div>
			<SendRoute stops={steps} />
			{other && (
				<p className="text-muted-foreground text-xs">
					{t('devices.route.alsoOn', { holder: other.holderName })}
				</p>
			)}
			<div className="flex items-center justify-between gap-2">
				<span className="text-muted-foreground text-xs">
					{t('devices.route.arrives', { name })}
				</span>
				{onCancel && (
					<Button size="sm" variant="outline" onClick={onCancel}>
						{t('devices.route.cancel')}
					</Button>
				)}
			</div>
		</section>
	)
}
