import { PlayIcon, ShuffleIcon } from '@phosphor-icons/react'
import { useMemo, useState } from 'react'
import { Switch } from '@/components/ui/switch'
import { Sky } from '@/components/waftling/Waftling'
import { useTranslation } from '@/i18n'
import { cn } from '@/lib/utils'
import { flatSVG } from '@/lib/waftling/flat'
import { BODY_COLORS } from '@/lib/waftling/palette'
import { feelCurve } from '@/lib/waftling/physics'
import {
	BODIES,
	COLOR_NAMES,
	ENERGIES,
	EXTRAS,
	EYES,
	FEELS,
	MOUTHS,
	type Mood,
	PRESETS,
	type Recipe,
	SKY_NAMES,
	shuffled,
} from '@/lib/waftling/recipe'

const svgUrl = (svg: string) =>
	`data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
const SECTIONS = ['look', 'colour', 'motion'] as const
type Section = (typeof SECTIONS)[number]
// Each reaction is tied to something Waft does.
const REACTIONS = [
	{ mood: 'excited', key: 'face.react.excited' },
	{ mood: 'love', key: 'face.react.love' },
	{ mood: 'happy', key: 'face.react.happy' },
	{ mood: 'surprised', key: 'face.react.surprised' },
	{ mood: 'sleepy', key: 'face.react.sleepy' },
] as const satisfies readonly { mood: Mood; key: string }[]
const tile =
	'grid shrink-0 place-items-center rounded-2xl bg-muted/60 transition-colors focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-primary/15 aria-pressed:ring-2 aria-pressed:ring-primary'

function Label({ children }: { children: React.ReactNode }) {
	return (
		<h3 className="mt-5 mb-2 font-medium text-muted-foreground text-xs">
			{children}
		</h3>
	)
}

/** A row of choices that scrolls sideways, like the emoji rows. */
function Row({
	label,
	children,
}: {
	label: string
	children: React.ReactNode
}) {
	return (
		<fieldset className="min-w-0 border-0 p-0">
			<legend className="contents">
				<Label>{label}</Label>
			</legend>
			<div className="-mx-6 flex gap-2 overflow-x-auto px-6 pb-1 [scrollbar-width:none]">
				{children}
			</div>
		</fieldset>
	)
}

/** A segmented choice for a few short options. */
export function Segmented<T extends string>({
	value,
	options,
	label,
	name,
	onChange,
}: {
	value: T
	options: readonly T[]
	label: (v: T) => string
	/** What the group chooses, for screen readers. */
	name?: string
	onChange: (v: T) => void
}) {
	return (
		<fieldset className="m-0 grid w-full min-w-0 auto-cols-fr grid-flow-col gap-1 rounded-full border-0 bg-muted/60 p-1">
			{name && <legend className="sr-only">{name}</legend>}
			{options.map((o) => (
				<button
					key={o}
					type="button"
					aria-pressed={value === o}
					onClick={() => onChange(o)}
					className="min-h-9 rounded-full px-3 font-medium text-muted-foreground text-sm transition-colors focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-background aria-pressed:text-foreground aria-pressed:shadow-sm"
				>
					{label(o)}
				</button>
			))}
		</fieldset>
	)
}

/** The spring a feel uses, drawn as the move it makes over one second. */
function Curve({ feel }: { feel: Recipe['feel'] }) {
	const d = useMemo(() => {
		const pts = feelCurve(feel)
		return pts
			.map(
				([x, y], i) =>
					`${i ? 'L' : 'M'}${(4 + x * 92).toFixed(1)} ${(36 - y * 26).toFixed(1)}`
			)
			.join(' ')
	}, [feel])
	return (
		<svg viewBox="0 0 100 44" aria-hidden className="h-11 w-full">
			<path
				d="M4 10 H96"
				className="stroke-border"
				strokeDasharray="2 3"
				fill="none"
			/>
			<path
				d={d}
				className="stroke-primary"
				strokeWidth="2.5"
				fill="none"
				strokeLinecap="round"
			/>
		</svg>
	)
}

/**
 * The Character tab of the face picker: start from a ready-made Waftling,
 * then change how it looks, its colours and how it moves.
 */
export function FaceStudio({
	recipe,
	onChange,
	onPlay,
}: {
	recipe: Recipe
	onChange: (r: Recipe) => void
	/** Act a mood out on the live preview. */
	onPlay: (mood: Mood | 'hop') => void
}) {
	const { t } = useTranslation()
	const [section, setSection] = useState<Section>('look')
	const set = <K extends keyof Recipe>(key: K, value: Recipe[K]) =>
		onChange({ ...recipe, [key]: value })
	// Thumbnails show each option on the current character, so the choice is concrete.
	const thumbs = useMemo(() => {
		const of = <K extends keyof Recipe>(key: K, list: readonly Recipe[K][]) =>
			list.map((v) => [v, svgUrl(flatSVG({ ...recipe, [key]: v }))] as const)
		return {
			body: of('body', BODIES),
			eyes: of('eyes', EYES),
			mouth: of('mouth', MOUTHS),
			extra: of('extra', EXTRAS),
		}
	}, [recipe])
	const presets = useMemo(() => PRESETS.map((p) => svgUrl(flatSVG(p))), [])
	const isPreset = (p: Recipe) =>
		(['body', 'color', 'eyes', 'mouth', 'extra', 'sky'] as const).every(
			(k) => p[k] === recipe[k]
		)

	const parts = (key: 'body' | 'eyes' | 'mouth' | 'extra') => (
		<Row label={t(`face.${key}`)}>
			{thumbs[key].map(([v, url]) => (
				<button
					key={v}
					type="button"
					aria-pressed={recipe[key] === v}
					aria-label={t('face.option', {
						part: t(`face.${key}`),
						value: t(`face.${key}.${v}` as never),
					})}
					onClick={() => set(key, v as never)}
					className={cn(tile, 'size-16')}
				>
					<img src={url} alt="" className="size-14" />
				</button>
			))}
		</Row>
	)

	return (
		<div>
			<Row label={t('face.startFrom')}>
				<button
					type="button"
					onClick={() => {
						onChange(shuffled(recipe))
						onPlay('hop')
					}}
					className={cn(tile, 'size-16 flex-col gap-0.5 font-medium text-xs')}
				>
					<ShuffleIcon className="size-5" weight="bold" />
					{t('face.shuffle')}
				</button>
				{PRESETS.map((p, i) => (
					<button
						key={presets[i]}
						type="button"
						aria-pressed={isPreset(p)}
						aria-label={t('face.preset', { n: i + 1 })}
						onClick={() => {
							onChange({
								...p,
								style: recipe.style,
								feel: recipe.feel,
								energy: recipe.energy,
								reactions: recipe.reactions,
							})
							onPlay('hop')
						}}
						className="relative isolate size-16 shrink-0 overflow-hidden rounded-full ring-offset-2 ring-offset-background focus-visible:outline-2 focus-visible:outline-ring aria-pressed:ring-2 aria-pressed:ring-primary"
					>
						<Sky sky={p.sky} still />
						<img
							src={presets[i]}
							alt=""
							className="absolute inset-x-[2%] top-[14%] w-[96%]"
						/>
					</button>
				))}
			</Row>

			<div className="sticky top-0 z-10 -mx-6 mt-4 bg-popover/95 px-6 py-2 backdrop-blur">
				<Segmented
					value={section}
					options={SECTIONS}
					label={(s) => t(`face.section.${s}`)}
					onChange={setSection}
				/>
			</div>

			{section === 'look' && (
				<div>
					{parts('body')}
					{parts('eyes')}
					{parts('mouth')}
					{parts('extra')}
				</div>
			)}

			{section === 'colour' && (
				<div>
					<Row label={t('face.bodyColour')}>
						{COLOR_NAMES.map((c) => (
							<button
								key={c}
								type="button"
								aria-pressed={recipe.color === c}
								aria-label={t('face.option', {
									part: t('face.bodyColour'),
									value: t(`face.color.${c}`),
								})}
								onClick={() => set('color', c)}
								style={{ background: BODY_COLORS[c] }}
								className="size-11 shrink-0 rounded-full ring-1 ring-border ring-offset-2 ring-offset-background focus-visible:outline-2 focus-visible:outline-ring aria-pressed:ring-2 aria-pressed:ring-primary"
							/>
						))}
					</Row>
					<Row label={t('face.sky')}>
						{SKY_NAMES.map((s) => (
							<button
								key={s}
								type="button"
								aria-pressed={recipe.sky === s}
								aria-label={t('face.option', {
									part: t('face.sky'),
									value: t(`face.sky.${s}`),
								})}
								onClick={() => set('sky', s)}
								className="relative isolate size-11 shrink-0 overflow-hidden rounded-full ring-1 ring-border ring-offset-2 ring-offset-background focus-visible:outline-2 focus-visible:outline-ring aria-pressed:ring-2 aria-pressed:ring-primary"
							>
								<Sky sky={s} still />
							</button>
						))}
					</Row>
					<div className="mt-5 flex items-center justify-between gap-3 text-sm">
						{t('face.cheeks')}
						<Switch
							checked={recipe.cheeks}
							onCheckedChange={(v) => set('cheeks', v)}
							aria-label={t('face.cheeks')}
						/>
					</div>
				</div>
			)}

			{section === 'motion' && (
				<div>
					<Label>{t('face.style')}</Label>
					<Segmented
						value={recipe.style}
						options={['flat', '3d'] as const}
						label={(s) => t(`face.style.${s}`)}
						onChange={(s) => set('style', s)}
					/>
					<p className="mt-2 text-muted-foreground text-xs">
						{t(`face.style.hint.${recipe.style}`)}
					</p>

					<fieldset className="min-w-0 border-0 p-0">
						<legend className="contents">
							<Label>{t('face.feel')}</Label>
						</legend>
						<div className="grid grid-cols-3 gap-2">
							{FEELS.map((f) => (
								<button
									key={f}
									type="button"
									aria-pressed={recipe.feel === f}
									onClick={() => {
										set('feel', f)
										onPlay('hop')
									}}
									className="flex flex-col rounded-2xl bg-muted/60 p-2 text-left transition-colors focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-primary/15 aria-pressed:ring-2 aria-pressed:ring-primary"
								>
									<Curve feel={f} />
									<span className="mt-1 block font-medium text-sm">
										{t(`face.feel.${f}`)}
									</span>
									<span className="block text-muted-foreground text-xs leading-snug">
										{t(`face.feel.${f}.hint`)}
									</span>
								</button>
							))}
						</div>
					</fieldset>

					<Label>{t('face.energy')}</Label>
					<Segmented
						value={recipe.energy}
						options={ENERGIES}
						label={(e) => t(`face.energy.${e}`)}
						onChange={(e) => set('energy', e)}
					/>
					<p className="mt-2 text-muted-foreground text-xs">
						{t(`face.energy.${recipe.energy}.hint`)}
					</p>

					<div className="mt-5 flex items-center justify-between gap-3 font-medium text-sm">
						{t('face.reactions')}
						<Switch
							checked={recipe.reactions}
							onCheckedChange={(v) => set('reactions', v)}
							aria-label={t('face.reactions')}
						/>
					</div>
					<p className="mt-1 text-muted-foreground text-xs">
						{t('face.reactions.hint')}
					</p>
					<ul
						className={cn('mt-2 grid gap-1', !recipe.reactions && 'opacity-50')}
					>
						{REACTIONS.map((r) => (
							<li
								key={r.mood}
								className="flex items-center justify-between gap-3 rounded-xl bg-muted/40 py-1 ps-3 pe-1 text-sm"
							>
								{t(r.key)}
								<button
									type="button"
									disabled={!recipe.reactions}
									onClick={() => onPlay(r.mood)}
									aria-label={t('face.react.play', { event: t(r.key) })}
									className="grid size-9 place-items-center rounded-full text-primary hover:bg-primary/10 focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground"
								>
									<PlayIcon weight="fill" className="size-4" />
								</button>
							</li>
						))}
					</ul>
				</div>
			)}
		</div>
	)
}
