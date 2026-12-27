import {
	ArrowSquareOutIcon,
	ClipboardTextIcon,
	GearSixIcon,
	type Icon,
	MagnifyingGlassIcon,
	UserPlusIcon,
	XIcon,
} from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { type KeyboardEvent, useRef } from 'react'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useTranslation } from '@/i18n'
import { itemsTitle, toFace } from '@/lib/format'
import { fade } from '@/lib/motion'
import { canStop, type PanelPerson } from '@/lib/panel'
import { cn } from '@/lib/utils'
import { ContactFace } from './ContactFace'

/**
 * What a click on Waft's icon in the Mac's menu bar opens: everyone to send
 * to, one click from the file picker. Files dragged onto the icon can be
 * dropped on a person here.
 */
export function MenuPanel({
	people,
	query,
	onQuery,
	anyone,
	dropping,
	preparing,
	problem,
	onFiles,
	onAnswer,
	onClipboard,
	onStop,
	onSettings,
	onAdd,
	onOpen,
}: {
	people: PanelPerson[]
	query: string
	onQuery: (query: string) => void
	/** There are contacts, whether or not they match. */
	anyone: boolean
	/** Files are dragged over the panel, `to` the person under them. */
	dropping?: { to: string | null } | null
	/** Files are being read for this person: a big one takes a while. */
	preparing?: string | null
	/** Why nothing went to this person. */
	problem?: { to: string; text: string } | null
	onFiles: (person: PanelPerson) => void
	/** Opens Waft at what this person wants to send. */
	onAnswer: (transfer: string) => void
	onClipboard: (person: PanelPerson) => void
	onStop: (person: PanelPerson) => void
	onSettings: () => void
	onAdd: () => void
	onOpen: () => void
}) {
	const { t } = useTranslation()
	const root = useRef<HTMLElement>(null)

	const pick = (person: PanelPerson) =>
		person.activity?.kind === 'offered'
			? onAnswer(person.activity.view.id)
			: onFiles(person)

	// Up and down walk the search field, the people and the two rows below.
	const walk = (e: KeyboardEvent) => {
		const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0
		if (!step) return
		const stops = [
			...(root.current?.querySelectorAll<HTMLElement>('input, [data-stop]') ??
				[]),
		]
		// A row's own button counts as its row.
		const on = document.activeElement
		const at = stops.findIndex(
			(stop) => stop === on || stop.closest('li')?.contains(on)
		)
		e.preventDefault()
		stops[(at + step + stops.length) % stops.length]?.focus()
	}

	return (
		<main
			ref={root}
			onKeyDown={walk}
			aria-label="Waft"
			className="flex w-full select-none flex-col bg-background pb-1.5 text-foreground"
		>
			<header className="relative flex h-11 items-center justify-center">
				<h1 className="font-bold text-sm tracking-tight">
					{dropping ? t('panel.dropHint') : 'Waft'}
				</h1>
				<Button
					size="icon-sm"
					variant="ghost"
					aria-label={t('panel.settings')}
					onClick={onSettings}
					className="absolute right-2 rounded-full text-muted-foreground"
				>
					<GearSixIcon />
				</Button>
			</header>

			{anyone && (
				<div className="relative mx-3 mb-2 flex items-center">
					<MagnifyingGlassIcon className="pointer-events-none absolute left-3 z-10 size-4 text-muted-foreground" />
					<Input
						type="search"
						value={query}
						onChange={(e) => onQuery(e.target.value)}
						onKeyDown={(e) => {
							if (e.key === 'Enter' && people[0]) pick(people[0])
						}}
						placeholder={t('panel.search')}
						aria-label={t('panel.search')}
						autoComplete="off"
						spellCheck={false}
						className="rounded-xl text-sm [&>input]:h-8 [&>input]:pl-9"
					/>
				</div>
			)}

			{people.length > 0 ? (
				<ul className="flex max-h-[22rem] flex-col divide-y divide-border/70 overflow-y-auto px-1.5 py-1">
					{people.map((person) => (
						<PersonRow
							key={person.devices[0]?.id}
							person={person}
							target={dropping?.to === person.to.id}
							preparing={preparing === person.to.id}
							problem={problem?.to === person.to.id ? problem.text : undefined}
							onPick={() => pick(person)}
							onClipboard={() => onClipboard(person)}
							onStop={() => onStop(person)}
						/>
					))}
				</ul>
			) : (
				<p className="text-balance px-8 pt-3 pb-5 text-center text-muted-foreground text-sm">
					{anyone
						? t('panel.noMatch', { name: query.trim() })
						: t('panel.nobody')}
				</p>
			)}

			<div className="mx-3.5 my-1.5 border-t" />
			<div className="flex flex-col px-1.5">
				<ActionRow icon={UserPlusIcon} label={t('panel.add')} onClick={onAdd} />
				<ActionRow
					icon={ArrowSquareOutIcon}
					label={t('panel.open')}
					onClick={onOpen}
				/>
			</div>
		</main>
	)
}

const row =
	'flex w-full items-center gap-3 rounded-xl px-2 text-left outline-none transition-colors hover:bg-primary/8 focus-visible:bg-primary/8 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset'

function PersonRow({
	person,
	target,
	preparing,
	problem,
	onPick,
	onClipboard,
	onStop,
}: {
	person: PanelPerson
	target: boolean
	preparing: boolean
	problem?: string
	onPick: () => void
	onClipboard: () => void
	onStop: () => void
}) {
	const { t } = useTranslation()
	const { to, activity } = person
	const { text, tone } = usePersonStatus(person)
	const going =
		activity?.kind === 'asking' ||
		activity?.kind === 'moving' ||
		activity?.kind === 'waiting'
	const stoppable = canStop(person)
	const receiving =
		activity?.kind === 'moving' && activity.view.direction === 'receive'
	const face = toFace(to)
	return (
		<li data-to={to.id} className="group relative">
			<button
				type="button"
				data-stop
				onClick={onPick}
				aria-label={t(
					activity?.kind === 'offered' ? 'panel.answer' : 'panel.sendFilesTo',
					{ name: to.name }
				)}
				aria-describedby={`panel-${to.id}`}
				className={cn(
					row,
					'min-h-12 py-1 pr-11',
					target && 'bg-primary/14 ring-2 ring-primary ring-inset'
				)}
			>
				<span className="relative grid size-10 shrink-0 place-items-center">
					<ContactFace
						// The ring takes the dot's place.
						contact={{
							...face,
							presence: activity && to.online ? undefined : face.presence,
						}}
						size={34}
						showLabel={false}
						progress={
							activity?.kind === 'moving' || activity?.kind === 'asking'
								? activity.percent
								: activity?.kind === 'done'
									? 100
									: undefined
						}
						tone={activity?.kind === 'done' ? 'success' : 'default'}
					/>
				</span>
				<span className="min-w-0 flex-1">
					<span className="block truncate font-semibold text-sm leading-5">
						{to.name}
					</span>
					<span
						id={`panel-${to.id}`}
						// Each new percentage would be read out.
						aria-live={activity?.kind === 'moving' ? 'off' : 'polite'}
						className={cn(
							'block text-xs tabular-nums leading-4',
							problem ? 'text-warning-foreground' : ['truncate', tone]
						)}
					>
						{problem ??
							(preparing && !going ? (
								<TextShimmer as="span">{t('sendScreen.preparing')}</TextShimmer>
							) : (
								text
							))}
					</span>
				</span>
			</button>
			<AnimatePresence initial={false} mode="wait">
				<motion.span
					key={stoppable ? 'stop' : 'clipboard'}
					initial={{ opacity: 0, scale: 0.8 }}
					animate={{ opacity: 1, scale: 1 }}
					exit={{ opacity: 0, scale: 0.8 }}
					transition={fade.fast}
					className="absolute inset-y-0 right-2 flex items-center"
				>
					{stoppable ? (
						<Button
							size="icon-sm"
							variant="ghost"
							title={t('panel.stop')}
							aria-label={t(
								receiving ? 'panel.stopReceiving' : 'panel.stopFor',
								{ name: to.name }
							)}
							onClick={onStop}
							className="rounded-full text-muted-foreground"
						>
							<XIcon />
						</Button>
					) : (
						<Button
							size="icon-sm"
							variant="ghost"
							title={t('panel.sendClipboard')}
							aria-label={t('panel.sendClipboardTo', { name: to.name })}
							onClick={onClipboard}
							className="rounded-full text-muted-foreground opacity-60 group-hover:opacity-100 focus-visible:opacity-100"
						>
							<ClipboardTextIcon />
						</Button>
					)}
				</motion.span>
			</AnimatePresence>
		</li>
	)
}

/** The line under someone's name. */
function usePersonStatus({ to, devices, activity }: PanelPerson) {
	const { t } = useTranslation()
	const muted = 'text-muted-foreground'
	if (!activity) {
		const device =
			devices.length > 1
				? t('devices.count', { count: devices.length })
				: toFace(to).device
		return { text: to.online ? device : t('panel.offline'), tone: muted }
	}
	if (activity.kind === 'waiting')
		return { text: t('panel.waiting'), tone: muted }
	const { view, kind } = activity
	const receiving = view.direction === 'receive'
	const what = itemsTitle(view.items)
	if (kind === 'asking') return { text: t('panel.asking'), tone: muted }
	if (kind === 'offered')
		return { text: t('panel.offered', { what }), tone: 'text-primary' }
	if (kind === 'moving')
		return {
			text: `${activity.percent}% · ${what}`,
			tone: 'text-primary',
		}
	if (kind === 'done')
		return {
			text: t(receiving ? 'panel.received' : 'panel.sent', { what }),
			tone: 'text-success-foreground',
		}
	if (kind === 'noAnswer')
		return { text: t('outcome.noAnswer'), tone: 'text-warning-foreground' }
	return {
		text: t(
			kind === 'declined'
				? 'panel.declined'
				: receiving
					? 'panel.notReceived'
					: 'panel.failed'
		),
		tone: 'text-destructive-foreground',
	}
}

function ActionRow({
	icon: RowIcon,
	label,
	onClick,
}: {
	icon: Icon
	label: string
	onClick: () => void
}) {
	return (
		<button
			type="button"
			data-stop
			onClick={onClick}
			className={cn(row, 'h-10')}
		>
			<span className="grid w-10 shrink-0 place-items-center">
				<span className="grid size-8 place-items-center rounded-full bg-primary/10 text-primary">
					<RowIcon className="size-4" weight="duotone" />
				</span>
			</span>
			<span className="font-medium text-sm">{label}</span>
		</button>
	)
}
