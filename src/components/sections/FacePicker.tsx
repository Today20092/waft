import {
	BirdIcon,
	ButterflyIcon,
	CactusIcon,
	CatIcon,
	CoffeeIcon,
	FishIcon,
	FlowerLotusIcon,
	GameControllerIcon,
	HeartIcon,
	LeafIcon,
	LightningIcon,
	MagnifyingGlassIcon,
	MoonStarsIcon,
	MountainsIcon,
	MusicNotesIcon,
	PawPrintIcon,
	PlanetIcon,
	RocketIcon,
	SnowflakeIcon,
	StarIcon,
	SunIcon,
} from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { FaceStudio } from '@/components/sections/FaceStudio'
import { Segmented } from '@/components/sections/Segmented'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import {
	WaftlingFace,
	type WaftlingHandle,
} from '@/components/waftling/Waftling'
import { useTranslation } from '@/i18n'
import {
	BACKGROUNDS,
	type Background,
	backgroundFor,
	type FaceContent,
	initialsOf,
	inkFor,
	recipeFor,
	renderFace,
} from '@/lib/faces'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'
import { recipePicture } from '@/lib/waftling/picture'
import {
	type Mood,
	parseRecipe,
	type Recipe,
	serialize,
} from '@/lib/waftling/recipe'

// Fluent Emoji Flat, © Microsoft, MIT: https://github.com/microsoft/fluentui-emoji
// (public/emoji, from scripts/fluent-emoji.mjs).
const emojiUrl = (slug: string) =>
	`${import.meta.env.BASE_URL}emoji/${slug}.svg`
type Index = { groups: string[]; emoji: [string, number, string][] }
// Animals first: a face doesn't need to be a person.
const SUGGESTED = [
	'fox',
	'panda',
	'cat_face',
	'dog_face',
	'frog',
	'owl',
	'octopus',
	'penguin',
	'turtle',
	'koala',
	'tiger_face',
	'rabbit_face',
	'hedgehog',
	'otter',
]
const ICONS = {
	cat: CatIcon,
	bird: BirdIcon,
	butterfly: ButterflyIcon,
	paw: PawPrintIcon,
	fish: FishIcon,
	leaf: LeafIcon,
	lotus: FlowerLotusIcon,
	cactus: CactusIcon,
	mountains: MountainsIcon,
	sun: SunIcon,
	moon: MoonStarsIcon,
	snowflake: SnowflakeIcon,
	lightning: LightningIcon,
	planet: PlanetIcon,
	rocket: RocketIcon,
	star: StarIcon,
	heart: HeartIcon,
	music: MusicNotesIcon,
	coffee: CoffeeIcon,
	game: GameControllerIcon,
}
// The file name is the emoji's CLDR name: star-struck, cat_face.
const label = (slug: string) => slug.replace(/[_-]/g, ' ')

/** Small pictures of each background for its swatch, drawn once. */
let swatches: Promise<string[]> | undefined
const swatchImages = () => {
	swatches ??= Promise.all(BACKGROUNDS.map((bg) => renderFace(null, bg, 64)))
	return swatches
}

/** Build a face: a Waftling character, or an emoji, icon or your initials on a background, with a live preview. */
export function FacePicker({
	open,
	onOpenChange,
	name,
	seed,
	face,
	wearer,
	onPick,
}: {
	open: boolean
	onOpenChange: (open: boolean) => void
	/** The device's name, for the initials option. */
	name: string
	/** Its device id, which picks the background it opens on. */
	seed: string
	/** The Waftling it wears now, to keep editing it. */
	face?: string | null
	/** Who gets the face, when there is a choice. */
	wearer?: string
	/** The picture contacts see, and the Waftling recipe behind it ('' for none). */
	onPick: (photo: string, face: string) => void
}) {
	const { t } = useTranslation()
	const [tab, setTab] = useState<'character' | 'emoji'>('character')
	const [recipe, setRecipe] = useState<Recipe>(
		// Opens on the character this device already wears, so a tweak starts from it.
		() => parseRecipe(face) ?? recipeFor(seed)
	)
	// Changed since (on another of my devices, or a photo instead): start from
	// that, but never under someone's hands.
	const startedFrom = useRef(face)
	useEffect(() => {
		if (open || startedFrom.current === face) return
		startedFrom.current = face
		setRecipe(parseRecipe(face) ?? recipeFor(seed))
	}, [open, face, seed])
	const live = useRef<WaftlingHandle>(null)
	const calm = useRef<ReturnType<typeof setTimeout>>()
	// A played reaction runs for a moment, then the preview settles back to calm.
	const play = (mood: Mood | 'hop') => {
		if (mood === 'hop') return live.current?.hop()
		live.current?.react(mood)
		clearTimeout(calm.current)
		calm.current = setTimeout(() => live.current?.react('none'), 2600)
	}
	useEffect(() => () => clearTimeout(calm.current), [])
	const [index, setIndex] = useState<Index>()
	const [swatchUrls, setSwatchUrls] = useState<string[]>([])
	const [query, setQuery] = useState('')
	const [content, setContent] = useState<FaceContent>({
		kind: 'emoji',
		url: emojiUrl('fox'),
	})
	const [bg, setBg] = useState<Background>(() => backgroundFor(seed))
	const [preview, setPreview] = useState<string>()
	const initials = initialsOf(name) || '?'
	// Mounted lazily on first open; a drawer that mounts already open doesn't show, so open it one render later.
	const [shown, setShown] = useState(false)
	useEffect(() => {
		setShown(open)
		// Each visit starts from the whole library.
		if (open) setQuery('')
	}, [open])

	// The library (about 1,000 emoji) loads only once the picker opens.
	useEffect(() => {
		if (!open || index) return
		// A failed load leaves the picker closed rather than stuck on Loading.
		void import('@/assets/emoji.json').then(
			(m) => setIndex(m.default as Index),
			() => onOpenChange(false)
		)
		void swatchImages().then(setSwatchUrls)
	}, [open, index, onOpenChange])

	useEffect(() => {
		let live = true
		renderFace(content, bg).then(
			(url) => live && setPreview(url),
			() => {}
		)
		return () => {
			live = false
		}
	}, [content, bg])

	const sections = useMemo(() => {
		if (!index) return []
		const q = query.trim().toLowerCase()
		if (q) {
			// Every typed word starts some word of the emoji's name or keywords;
			// whole-word matches ("cat") before partial ones ("catch").
			const terms = q.split(/\s+/)
			const score = (words: string) => {
				const tokens = words.split(' ')
				let n = 0
				for (const term of terms) {
					if (tokens.includes(term)) n += 2
					else if (tokens.some((w) => w.startsWith(term))) n += 1
					else return 0
				}
				return n
			}
			const hits = index.emoji
				.map((e) => [e, score(e[2])] as const)
				.filter(([, n]) => n > 0)
				.sort((a, b) => b[1] - a[1])
				.map(([e]) => e)
			return [{ title: '', items: hits }]
		}
		const bySlug = new Map(index.emoji.map((e) => [e[0], e] as const))
		return [
			{
				title: t('contacts.face.suggested'),
				items: SUGGESTED.flatMap((s) => {
					const e = bySlug.get(s)
					return e ? [e] : []
				}),
			},
			...index.groups.map((title, g) => ({
				title,
				items: index.emoji.filter((e) => e[1] === g),
			})),
		]
	}, [index, query, t])

	const isPicked = (url: string) =>
		content.kind === 'emoji' && content.url === url
	const save = async () => {
		try {
			if (tab === 'character')
				onPick(await recipePicture(recipe), serialize(recipe))
			else onPick(await renderFace(content, bg), '')
			onOpenChange(false)
		} catch {
			toastManager.add({ title: t('contacts.failed'), type: 'error' })
		}
	}

	return (
		<Drawer open={shown} onOpenChange={onOpenChange}>
			<DrawerPopup showBar className="h-[88dvh]">
				<DrawerHeader className="items-center gap-3">
					<DrawerTitle>
						{wearer
							? t('contacts.pickFaceFor', { name: wearer })
							: t('contacts.pickFace')}
					</DrawerTitle>
					{tab === 'character' ? (
						<WaftlingFace
							ref={live}
							recipe={recipe}
							interactive
							label={t('contacts.face.preview')}
							className="size-28 shadow-lg ring-4 ring-background"
						/>
					) : (
						<motion.img
							key={preview}
							src={preview}
							alt={t('contacts.face.preview')}
							initial={{ scale: 0.92 }}
							animate={{ scale: 1 }}
							transition={spring.bouncy}
							className="size-28 rounded-full bg-muted ring-1 ring-border"
						/>
					)}
					<Segmented
						value={tab}
						options={['character', 'emoji'] as const}
						label={(k) => t(`face.tab.${k}`)}
						name={t('face.kind')}
						onChange={setTab}
					/>
					{tab === 'emoji' && (
						<>
							<fieldset className="-mx-6 flex min-w-0 border-0 w-[calc(100%+3rem)] gap-2 overflow-x-auto px-6 py-1 [scrollbar-width:none]">
								<legend className="sr-only">
									{t('contacts.face.background')}
								</legend>
								{BACKGROUNDS.map((b, i) => (
									<button
										key={b.id}
										type="button"
										aria-pressed={bg.id === b.id}
										aria-label={t('contacts.face.backgroundOption', {
											n: i + 1,
										})}
										onClick={() => setBg(b)}
										className={cn(
											'size-9 shrink-0 overflow-hidden rounded-full ring-offset-2 ring-offset-background transition-shadow focus-visible:outline-2 focus-visible:outline-ring',
											bg.id === b.id
												? 'ring-2 ring-primary'
												: 'ring-1 ring-border'
										)}
									>
										{swatchUrls[i] && (
											<img src={swatchUrls[i]} alt="" className="size-full" />
										)}
									</button>
								))}
							</fieldset>
							<div className="relative w-full">
								<MagnifyingGlassIcon className="-translate-y-1/2 pointer-events-none absolute top-1/2 left-3.5 size-4 text-muted-foreground" />
								<Input
									type="search"
									className="rounded-full ps-6"
									value={query}
									onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
										setQuery(e.target.value)
									}
									placeholder={t('contacts.face.search')}
									aria-label={t('contacts.face.search')}
									enterKeyHint="search"
								/>
							</div>
						</>
					)}
				</DrawerHeader>
				<DrawerPanel className="pt-2">
					{tab === 'character' && (
						<FaceStudio recipe={recipe} onChange={setRecipe} onPlay={play} />
					)}
					{tab === 'emoji' && (
						<>
							{!query && (
								<button
									type="button"
									aria-pressed={content.kind === 'initials'}
									onClick={() =>
										setContent({ kind: 'initials', text: initials })
									}
									className={cn(
										'mb-4 flex w-full items-center gap-3 rounded-2xl p-2 text-left text-sm focus-visible:outline-2 focus-visible:outline-ring',
										content.kind === 'initials'
											? 'bg-primary/15'
											: 'bg-muted/60'
									)}
								>
									<span
										className="grid size-10 place-items-center rounded-full font-semibold"
										style={{ background: bg.colors[0], color: inkFor(bg) }}
									>
										{initials}
									</span>
									{t('contacts.face.initials')}
								</button>
							)}
							{!query && (
								<section className="mb-4">
									<h3 className="mb-2 font-medium text-muted-foreground text-xs">
										{t('contacts.face.icons')}
									</h3>
									<div className="grid grid-cols-[repeat(auto-fill,minmax(2.75rem,1fr))] gap-1">
										{Object.entries(ICONS).map(([name, Icon]) => {
											const picked =
												content.kind === 'icon' && content.name === name
											return (
												<button
													key={name}
													type="button"
													aria-label={name}
													aria-pressed={picked}
													onClick={(e) => {
														// The drawn icon's own markup (Phosphor sets xmlns) is what the canvas draws.
														const svg =
															e.currentTarget.querySelector('svg')?.outerHTML
														if (svg) setContent({ kind: 'icon', name, svg })
													}}
													className={cn(
														'grid aspect-square place-items-center rounded-xl transition-colors focus-visible:outline-2 focus-visible:outline-ring',
														picked ? 'bg-primary/20' : 'hover:bg-muted'
													)}
												>
													<Icon weight="duotone" size={28} />
												</button>
											)
										})}
									</div>
								</section>
							)}
							{!index && (
								<p className="text-muted-foreground text-sm">
									{t('contacts.face.loading')}
								</p>
							)}
							{sections.map((s) => (
								<section key={s.title} className="mb-4">
									{s.title && (
										<h3 className="mb-2 font-medium text-muted-foreground text-xs">
											{s.title}
										</h3>
									)}
									{s.items.length === 0 ? (
										<p className="text-muted-foreground text-sm">
											{t('contacts.face.noMatch')}
										</p>
									) : (
										<div className="grid grid-cols-[repeat(auto-fill,minmax(2.75rem,1fr))] gap-1">
											{s.items.map(([slug]) => {
												const url = emojiUrl(slug)
												return (
													<button
														key={slug}
														type="button"
														aria-label={label(slug)}
														aria-pressed={isPicked(url)}
														onClick={() => setContent({ kind: 'emoji', url })}
														className={cn(
															'grid aspect-square place-items-center rounded-xl transition-colors focus-visible:outline-2 focus-visible:outline-ring',
															isPicked(url) ? 'bg-primary/20' : 'hover:bg-muted'
														)}
													>
														<img
															src={url}
															alt=""
															loading="lazy"
															className="size-3/4"
														/>
													</button>
												)
											})}
										</div>
									)}
								</section>
							))}
						</>
					)}
				</DrawerPanel>
				<DrawerFooter>
					<Button
						size="lg"
						className="w-full rounded-full"
						onClick={() => void save()}
					>
						{wearer
							? t('contacts.face.saveFor', { name: wearer })
							: t('contacts.face.use')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
