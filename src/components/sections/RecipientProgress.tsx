import { ArchiveIcon } from '@phosphor-icons/react'
import { animate, motion, useReducedMotion } from 'motion/react'
import {
	type ReactNode,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from 'react'
import { SlidingNumber } from '@/components/motion/sliding-number'
import { Swap } from '@/components/motion/swap'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { cascade, spring } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { type Contact, ContactFace } from './ContactFace'
import { TypeTile } from './SelectionCard'
import { type RouteStop, SendRoute } from './SendRoute'

/** Where one recipient's send is, as its route draws it. */
export type Stage =
	| 'asking'
	| 'moving'
	/** All of it is there; the saving, or word of it, is still to come. */
	| 'finishing'
	/** Asked to stop: how it ended isn't known yet. */
	| 'stopping'
	| 'done'
	| 'failed'
	| 'declined'
	| 'offline'
	| 'held'

export interface Recipient {
	/** A stable key for the row; without one, its place in the list. */
	id?: string
	contact: Contact
	/** 0–100 */
	value: number
	status: string
	/** Secondary line, e.g. why a transfer is slow and what to try. */
	hint?: string
	tone?: 'default' | 'warning' | 'error' | 'success'
	/** With a `source`: the route's state. */
	stage?: Stage
	/** With a `source`: the bytes go through a relay, drawn as a stop. */
	relay?: boolean
	/** With a `source`: which of its files is on its way now. */
	file?: number
	/** What to do next on this row (Send again), shown instead of the percent. */
	action?: ReactNode
	/** The status is work in progress, like a wake (#399). */
	shimmer?: boolean
	/**
	 * A holder takes it or has it: its stops, drawn in place of the face (#846).
	 * Under them, `hint` says what they can't and `status` adds to it.
	 */
	route?: RouteStop[]
}

/** What a send carries; given, each row draws its route from it. */
export interface Source {
	title: string
	detail: string
	files: { name: string; folder?: boolean }[]
}

const toneText = {
	default: 'text-muted-foreground',
	warning: 'text-warning-foreground',
	error: 'text-destructive-foreground',
	success: 'text-success-foreground',
}

// The route's geometry, in px: the trunk runs down the source's tiles, each
// branch curves off it into the face, which starts at the gutter's edge.
const TRUNK = 14
const GUTTER = 56
const FACE = 48
const STOP = 38
const branch = (end: number, y = 0) =>
	`M${TRUNK} ${y} C${TRUNK} ${y + 14} 18 ${y + 24} 28 ${y + 24} H${end}`

/**
 * One row per recipient: face with a progress ring, rolling percent, what's
 * happening. With a `source`, each row also draws the route to that person:
 * dotted while asking, a file travelling it once they accept (one per file,
 * as each starts), mint once it lands, broken if it drops.
 */
export function RecipientProgress({
	recipients,
	source,
}: {
	recipients: Recipient[]
	source?: Source
}) {
	return (
		<div className="flex flex-col gap-4">
			{source && <SourceRow source={source} />}
			<ul className={cn('flex flex-col', source ? 'gap-4' : 'gap-3')}>
				{recipients.map((r, i) => (
					<motion.li
						// Two rows can share a name and device (a contact and a link), so a fallback adds the place.
						key={r.id ?? `${i}:${r.contact.name}:${r.contact.device ?? ''}`}
						// Rows arrive one after another, so the eye can follow them down.
						initial={{ opacity: 0, y: 12 }}
						animate={{ opacity: 1, y: 0 }}
						transition={cascade(i)}
						className="relative flex items-center gap-3"
						style={source ? { paddingLeft: GUTTER } : undefined}
					>
						{source && (
							<RouteLine
								last={i === recipients.length - 1}
								// A route row's card draws its stops: the branch only leads there.
								stage={r.route ? 'offline' : (r.stage ?? 'asking')}
								relay={r.relay}
								file={source.files[r.file ?? 0] ?? source.files[0]}
								index={r.file ?? 0}
							/>
						)}
						{r.route ? (
							<RouteCard row={r} stops={r.route} />
						) : (
							<>
								<span
									className={cn(
										'transition-[opacity,filter] duration-(--fade-slow)',
										(r.stage === 'asking' || r.stage === 'held') &&
											'opacity-60',
										r.stage === 'declined' && 'opacity-40 grayscale'
									)}
								>
									<ContactFace
										contact={r.contact}
										size={source ? FACE : 52}
										progress={r.stage === 'held' ? undefined : r.value}
										tone={r.tone}
										showLabel={false}
									/>
								</span>
								<div className="min-w-0 flex-1">
									<div className="flex flex-wrap items-baseline gap-x-1.5 font-medium text-sm">
										<span className="truncate">{r.contact.name}</span>
										{r.contact.device && (
											<span className="truncate font-normal text-muted-foreground text-xs">
												{r.contact.device}
											</span>
										)}
									</div>
									{/* Each new status rises in, so the change is noticed. While moving, the
							    text carries a live speed, so only a new file or route counts as new. */}
									<motion.div
										key={
											r.stage === 'moving'
												? `moving:${r.file ?? 0}:${!!r.relay}`
												: r.status
										}
										initial={{ opacity: 0, y: 4 }}
										animate={{ opacity: 1, y: 0 }}
										className={cn(
											// Room for both lines, so a speed that wraps moves nothing.
											source ? 'line-clamp-2 min-h-8' : 'truncate',
											// Fixed-width digits, so a ticking speed doesn't nudge the line.
											'text-xs tabular-nums',
											toneText[r.tone ?? 'default']
										)}
									>
										{r.shimmer ? (
											<TextShimmer as="span">{r.status}</TextShimmer>
										) : (
											r.status
										)}
									</motion.div>
									{r.hint != null && (
										<p
											className={cn(
												'wrap-break-word text-muted-foreground text-xs tabular-nums',
												// Without a source the hint is the live line.
												!source && 'min-h-8 @3xl:min-h-4'
											)}
										>
											{r.hint}
										</p>
									)}
									<Announce
										// Without a stage (a link or code in use), each quarter of the way is news.
										beat={r.stage ?? Math.floor(r.value / 25)}
										text={`${r.contact.name}: ${r.stage ? [r.status, r.hint].filter(Boolean).join('. ') : `${r.value}%`}`}
									/>
									{/* Beside a hint, it would squeeze the words into a sliver. */}
									{r.hint && r.action && <div className="mt-2">{r.action}</div>}
								</div>
								{r.action
									? !r.hint && <span className="shrink-0">{r.action}</span>
									: r.stage !== 'held' &&
										r.stage !== 'offline' &&
										r.stage !== 'declined' && (
											<span
												className={cn(
													// As wide as 100%, so the words beside it keep their width.
													'flex min-w-12 shrink-0 items-baseline justify-end font-semibold text-lg tabular-nums',
													r.stage === 'done' && 'text-muted-foreground'
												)}
											>
												<SlidingNumber value={r.value} />
												<span className="text-muted-foreground text-xs">%</span>
											</span>
										)}
							</>
						)}
					</motion.li>
				))}
			</ul>
		</div>
	)
}

/**
 * A send a holder takes or has: where it is as stops in a row, then the one
 * or two lines the picture can't say.
 */
function RouteCard({ row, stops }: { row: Recipient; stops: RouteStop[] }) {
	const now = stops.find((s) => s.at === 'now')
	return (
		<div className="min-w-0 flex-1 rounded-2xl border bg-card px-1 pt-4 pb-3 text-center">
			<SendRoute stops={stops} label={row.contact.name} />
			{/* Room for both lines, so the copy ending moves nothing. */}
			<div className="mt-3 flex min-h-9 flex-col justify-center px-2 text-balance">
				{row.hint && (
					<p className="font-medium text-sm">
						<Swap on={row.hint}>{row.hint}</Swap>
					</p>
				)}
				<p className="text-muted-foreground text-xs tabular-nums">
					{/* By stage: the words carry a live percentage. */}
					<Swap on={row.stage ?? 'asking'}>{row.status}</Swap>
				</p>
			</div>
			<Announce
				beat={row.stage ?? 'asking'}
				// "You can close Waft." ends in its own full stop.
				text={`${row.contact.name}: ${[now && `${now.name}, ${now.note}`, row.hint?.replace(/\.$/, ''), row.status].filter(Boolean).join('. ')}`}
			/>
		</div>
	)
}

/**
 * Tells a screen reader each new stage once ("Sam: Delivered"), or each
 * quarter of the way ("Sender: 50%"), not every file or speed change between.
 */
function Announce({ beat, text }: { beat: Stage | number; text: string }) {
	const [said, say] = useState(text)
	const latest = useRef(text)
	latest.current = text
	// biome-ignore lint/correctness/useExhaustiveDependencies: only a new beat is news
	useEffect(() => say(latest.current), [beat])
	return (
		<span aria-live="polite" className="sr-only">
			{said}
		</span>
	)
}

/** The files being sent, fanned like a hand of cards, where the trunk starts. */
function SourceRow({ source }: { source: Source }) {
	const shown = source.files.slice(0, 3)
	const mid = (shown.length - 1) / 2
	return (
		<div className="flex items-center gap-3">
			<span className="relative grid size-7 shrink-0 place-items-center">
				{shown.map((f, i) => (
					<span
						// biome-ignore lint/suspicious/noArrayIndexKey: names can repeat across folders
						key={i}
						className="absolute rounded-lg bg-background shadow-sm ring-2 ring-background"
						style={{
							transform: `translateX(${(i - mid) * 7}px) rotate(${(i - mid) * 10}deg)`,
						}}
					>
						<TypeTile
							name={f.name}
							folder={f.folder}
							className="size-7 rounded-lg"
							iconClassName="size-4"
						/>
					</span>
				))}
			</span>
			<div className="min-w-0">
				<div className="truncate font-medium text-sm">{source.title}</div>
				<div className="text-muted-foreground text-xs">{source.detail}</div>
			</div>
		</div>
	)
}

function RouteLine({
	last,
	stage,
	relay,
	file,
	index,
}: {
	last: boolean
	stage: Stage
	relay?: boolean
	file?: Source['files'][number]
	index: number
}) {
	const reduce = useReducedMotion()
	const drawn =
		stage === 'moving' ||
		stage === 'finishing' ||
		stage === 'done' ||
		stage === 'held'
			? stage === 'held'
				? branch(STOP - 9)
				: branch(GUTTER - 6)
			: undefined
	const stroke = stage === 'done' ? 'var(--success)' : 'var(--primary)'
	return (
		<>
			{/* The trunk from the row above (or the source) to this branch, and on to the next row. */}
			<span
				aria-hidden="true"
				className={cn(
					'absolute -top-4 border-border border-l-2 border-dotted',
					!last && 'bottom-0'
				)}
				style={{
					left: TRUNK - 1,
					height: last ? 'calc(50% - 8px)' : undefined,
				}}
			/>
			<svg
				aria-hidden="true"
				width={GUTTER}
				height={24}
				className="absolute left-0 overflow-visible"
				style={{ top: 'calc(50% - 24px)' }}
			>
				<path
					d={branch(GUTTER - 6)}
					fill="none"
					strokeWidth={2}
					strokeLinecap="round"
					strokeDasharray="0 7"
					className={cn(
						// Dots walk toward them while we knock; they stop when they answer.
						stage === 'asking' && 'motion-safe:animate-route-march',
						stage === 'declined' || stage === 'offline'
							? 'stroke-border'
							: 'stroke-primary/50'
					)}
				/>
				{drawn && (
					<motion.path
						key={stage === 'held' ? 'held' : 'line'}
						d={drawn}
						fill="none"
						stroke={stroke}
						strokeWidth={2.5}
						strokeLinecap="round"
						initial={reduce ? false : { pathLength: 0 }}
						animate={{ pathLength: 1 }}
						transition={spring.smooth}
						style={{ transition: 'stroke var(--fade-slow)' }}
					/>
				)}
				{stage === 'failed' && (
					// Broken: the line it had, with gaps.
					<path
						d={branch(GUTTER - 6)}
						fill="none"
						stroke="var(--destructive)"
						strokeWidth={2.5}
						strokeLinecap="round"
						strokeDasharray="6 5"
					/>
				)}
				{relay && stage !== 'failed' && (
					<circle
						cx={STOP}
						cy={24}
						r={3.5}
						fill="var(--background)"
						stroke={stroke}
						strokeWidth={2}
					/>
				)}
				{stage === 'held' && (
					<g transform={`translate(${STOP} 24)`}>
						<circle
							r={9}
							fill="var(--background)"
							stroke="var(--border)"
							strokeWidth={2}
						/>
						<ArchiveIcon
							x={-6}
							y={-6}
							width={12}
							height={12}
							weight="fill"
							className="text-foreground"
						/>
					</g>
				)}
			</svg>
			{!reduce && file && (stage === 'moving' || stage === 'held') && (
				<Flight
					// A new file starting sends a new tile down the route.
					key={stage === 'held' ? 'held' : index}
					file={file}
					to={stage === 'held' ? STOP : GUTTER + FACE / 2}
				/>
			)}
		</>
	)
}

/** One file's tile, travelling the trunk and the branch on the smooth spring, landing in `to`. */
function Flight({ file, to }: { file: Source['files'][number]; to: number }) {
	const tile = useRef<HTMLSpanElement>(null)
	const path = useRef<SVGPathElement>(null)
	useLayoutEffect(() => {
		const el = tile.current
		const p = path.current
		const row = el?.parentElement
		if (!el || !p || !row || typeof p.getTotalLength !== 'function') return
		const mid = row.offsetHeight / 2
		// Down the trunk from the row above, then the row's own branch.
		p.setAttribute(
			'd',
			`M${TRUNK} ${mid - 40} V${mid - 24} ${branch(to, mid - 24)}`
		)
		const length = p.getTotalLength()
		const place = (v: number) => {
			const at = p.getPointAtLength(v * length)
			// It shrinks into the face as it lands, and goes.
			const scale = v > 0.8 ? 1 - (v - 0.8) * 2.5 : 1
			el.style.transform = `translate(${at.x}px, ${at.y}px) translate(-50%, -50%) scale(${scale})`
			el.style.opacity = String(v > 0.92 ? (1 - v) / 0.08 : 1)
		}
		place(0)
		const run = animate(0, 1, { ...spring.smooth, onUpdate: place })
		return () => run.stop()
	}, [to])
	return (
		<>
			<svg aria-hidden="true" width={0} height={0} className="absolute">
				<path ref={path} />
			</svg>
			<span
				ref={tile}
				aria-hidden="true"
				className="pointer-events-none absolute top-0 left-0 z-10 rounded-lg bg-background opacity-0 shadow-sm"
			>
				<TypeTile
					name={file.name}
					folder={file.folder}
					className="size-6 rounded-lg"
					iconClassName="size-3.5"
				/>
			</span>
		</>
	)
}
