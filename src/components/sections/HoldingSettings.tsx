import {
	ArrowRightIcon,
	CaretRightIcon,
	ClockIcon,
	DevicesIcon,
	HardDrivesIcon,
	type Icon,
	LightningIcon,
	LockKeyIcon,
	TrashIcon,
	UsersThreeIcon,
} from '@phosphor-icons/react'
import { useId, useState } from 'react'
import { ProgressCircle } from '@/components/charts/progress-circle'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	type Holding,
	type Settings,
	type SettingsPatch,
	useClient,
	useContacts,
	useHolding,
	useMyDevice,
} from '@/core'
import { type MessageKey, useTranslation } from '@/i18n'
import { HOLD_SENDS, markAnswered } from '@/lib/answered'
import { deviceKind, formatFileSize, toFace } from '@/lib/format'
import { cn } from '@/lib/utils'
import { ConfirmSheet } from './ConfirmSheet'
import { type Contact, ContactFace } from './ContactFace'
import { HoldingLimits } from './HoldingLimits'
import { SendRoute } from './SendRoute'
import { StatusNotice } from './StatusNotice'
import { FolderArt } from './settings/SettingsArt'

const GB = 2 ** 30

/** The three steps the picture shows for the switches that are on; `null` when both are off. */
export function holdingPicture(
	myDevices: boolean,
	contacts: boolean,
	rightAway = false
): [MessageKey, MessageKey, MessageKey] | null {
	if (!myDevices && !contacts) return null
	return contacts && !myDevices
		? [
				'holding.pictureFromContact',
				'holding.pictureHolds',
				'holding.pictureToAnyone',
			]
		: [
				'holding.pictureFromMine',
				rightAway ? 'holding.pictureHoldsNow' : 'holding.pictureHolds',
				'holding.pictureToMine',
			]
}

/** Whole GB, to one decimal under 10. */
export const toGb = (bytes: number) => {
	const gb = bytes / GB
	return gb < 10 ? Math.round(gb * 10) / 10 : Math.round(gb)
}

/**
 * Holder settings (store and forward): desktops keep sends for devices that are off.
 * Shows nothing where holding is unavailable (phones, tablets, the browser).
 */
export function HoldingSettings({ settings }: { settings: Settings }) {
	const { t } = useTranslation()
	const client = useClient()
	const holding = useHolding()
	const fail = useFail()
	const patch = (value: SettingsPatch) =>
		void client.patchSettings(value).catch(fail)

	// A folder to move held sends to (`null`: the app's own), waiting for a yes.
	const [moveTo, setMoveTo] = useState<string | null>()
	const [moving, setMoving] = useState(false)
	const chooseFolder = async () => {
		const path = await client.pickFolder().catch(fail)
		if (path) setMoveTo(path)
	}
	// The app restarts once the move is done, so only a failure comes back.
	const move = (dir: string | null) => {
		setMoveTo(undefined)
		setMoving(true)
		client
			.moveHeldDir(dir)
			.catch(fail)
			.finally(() => setMoving(false))
	}

	if (!holding?.available) return null
	const folder = settings.heldDir ?? t('holding.folderDefault')
	const picture = holdingPicture(
		settings.holdForMyDevices,
		settings.holdForContacts,
		settings.holdRightAway
	)
	// Free space: unknown (`null`), or under 1 GB, which still allows the 1 GB floor.
	const freeGb =
		holding.maxLimitBytes == null
			? undefined
			: Math.floor(holding.maxLimitBytes / GB)
	const maxGb = Math.max(1, freeGb ?? 1000)

	return (
		<div className="flex flex-col gap-3">
			{holding.folderMissing && (
				<StatusNotice
					tone="warning"
					title={t('holding.folderMissingTitle', { folder })}
				>
					{t('holding.folderMissingBody')}
				</StatusNotice>
			)}

			<div className="@container">
				<div className="grid gap-5 @3xl:grid-cols-[minmax(0,1fr)_22rem] items-start">
					<section className="min-w-0">
						{holding.items.length ? (
							<HeldList items={holding.items} showRoute />
						) : (
							<>
								<figure className="m-0 rounded-3xl bg-muted/60 px-4 py-3.5">
									{picture ? (
										<ol className="flex flex-wrap items-center gap-x-2 gap-y-1 font-medium text-sm">
											{picture.map((key, i) => (
												<li key={key} className="flex items-center gap-2">
													{i > 0 && (
														<ArrowRightIcon
															aria-hidden
															className="size-4 text-muted-foreground"
														/>
													)}
													{t(key)}
												</li>
											))}
										</ol>
									) : (
										<p className="m-0 text-muted-foreground text-sm">
											{t('holding.pictureOff')}
										</p>
									)}
								</figure>
								<p className="mt-4 px-1 text-muted-foreground text-sm">
									{t('holding.empty')}
								</p>
							</>
						)}
					</section>
					<aside className="grid min-w-0 gap-4">
						<section className="rounded-3xl bg-muted/60 px-5 pt-4 pb-2">
							<h2 className="mb-2 font-extrabold tracking-tight">
								{t('holding.who')}
							</h2>
							<div className="divide-y divide-border/70">
								<SwitchCard
									icon={DevicesIcon}
									label={t('holding.myDevices')}
									on={settings.holdForMyDevices}
									onChange={(on) => {
										// Chosen here: the offer to turn it on has its answer.
										markAnswered(HOLD_SENDS)
										patch({ holdForMyDevices: on })
									}}
								/>
								<SwitchCard
									icon={UsersThreeIcon}
									label={t('holding.contacts')}
									hint={t('holding.contactsHint')}
									on={settings.holdForContacts}
									onChange={(on) => patch({ holdForContacts: on })}
								/>

								{settings.holdForMyDevices && (
									<SwitchCard
										icon={LightningIcon}
										label={t('holding.rightAway')}
										hint={t('holding.rightAwayHint')}
										on={settings.holdRightAway}
										onChange={(on) => patch({ holdRightAway: on })}
									/>
								)}
							</div>
						</section>
						<section className="rounded-3xl bg-muted/60 p-4">
							<div className="mb-4 flex items-center gap-4">
								<ProgressCircle
									aria-label={t('holding.limit')}
									value={holding.usedBytes}
									max={settings.holdLimitBytes}
									color="var(--brand-mint)"
									size={60}
								>
									<HardDrivesIcon
										className="size-7 text-primary"
										weight="duotone"
									/>
								</ProgressCircle>
								<div>
									<h2 className="font-extrabold tracking-tight">
										{t('holding.storage')}
									</h2>
									<p className="text-sm text-muted-foreground tabular-nums">
										{t('holding.usage', {
											used: formatFileSize(holding.usedBytes),
											limit: toGb(settings.holdLimitBytes),
										})}
									</p>
									{holding.usedBytes >= settings.holdLimitBytes && (
										<p className="text-warning-foreground text-sm">
											{t('holding.full')}
										</p>
									)}
								</div>
							</div>
							<HoldingLimits
								limit={toGb(settings.holdLimitBytes)}
								days={settings.holdKeepDays}
								max={maxGb}
								hint={
									freeGb === undefined
										? t('holding.limitHintUnknown')
										: freeGb < 1
											? t('holding.limitHintFull')
											: t('holding.limitHint', { max: freeGb })
								}
								onLimit={(n) => patch({ holdLimitBytes: n * GB })}
								onDays={(n) => patch({ holdKeepDays: n })}
							/>
							<button
								type="button"
								disabled={moving}
								onClick={() => void chooseFolder()}
								className="mt-2.5 flex w-full items-center gap-2 rounded-2xl bg-background p-3 text-start hover:bg-primary/10 focus-visible:outline-2 focus-visible:outline-ring"
							>
								<span className="w-14 shrink-0 [&>svg]:m-0">
									<FolderArt />
								</span>
								<span className="min-w-0 grow">
									<span className="block font-medium text-muted-foreground text-xs">
										{t('holding.folder')}
									</span>
									<strong className="block wrap-anywhere text-sm">
										{moving ? t('holding.folderMoving') : folder}
									</strong>
									<span className="sr-only">{t('holding.folderChange')}</span>
								</span>
								<CaretRightIcon
									aria-hidden
									className="shrink-0 text-muted-foreground"
								/>
							</button>
							{settings.heldDir && (
								<Button
									className="mt-2 w-full"
									variant="ghost"
									disabled={moving}
									onClick={() => setMoveTo(null)}
								>
									{t('holding.folderReset')}
								</Button>
							)}
						</section>
						<p className="text-center text-xs text-muted-foreground wrap-anywhere">
							<LockKeyIcon aria-hidden className="inline me-1 size-4" />
							{t('holding.needsOpen')}{' '}
							{settings.holdTurnedOnBy &&
								t('holding.turnedOnBy', { name: settings.holdTurnedOnBy })}
						</p>
					</aside>
				</div>
			</div>
			<ConfirmSheet
				open={moveTo !== undefined}
				onOpenChange={(open) => !open && setMoveTo(undefined)}
				title={t('holding.folderConfirmTitle', {
					folder: moveTo ?? t('holding.folderDefault'),
				})}
				body={t('holding.folderConfirmBody')}
				action={t('holding.folderConfirm')}
				onConfirm={() => move(moveTo ?? null)}
			/>
		</div>
	)
}

function useFail() {
	const { t } = useTranslation()
	return (e: unknown) =>
		toastManager.add({
			title: t('contacts.failed'),
			description: errorMessage(e),
			type: 'error',
		})
}

/**
 * One line for Settings and the Devices map: off, the folder missing, or
 * how much is held. `undefined` until both load.
 */
export function holdingSummary(
	holding: Holding | undefined,
	settings: Settings | undefined,
	t: ReturnType<typeof useTranslation>['t']
) {
	if (!holding || !settings) return undefined
	if (!settings.holdForMyDevices && !settings.holdForContacts)
		return t('holding.summaryOff')
	if (holding.folderMissing) return t('holding.summaryMissing')
	return t('holding.summary', {
		used: formatFileSize(holding.usedBytes),
		limit: toGb(settings.holdLimitBytes),
		count: holding.items.length,
	})
}

/** What this desktop holds: who, size and expiry, each droppable. */
export function HeldList({
	items,
	showRoute = false,
}: {
	items: Holding['items']
	showRoute?: boolean
}) {
	const { t } = useTranslation()
	const client = useClient()
	const fail = useFail()
	const { data: contacts } = useContacts()
	const [selection, select] = useState<string>()
	const key = (h: Holding['items'][number]) => `${h.id}-${h.forDevice}`
	const current = items.find((h) => key(h) === selection) ?? items[0]
	// A contact's devices can have names and kinds even if we haven't paired with them.
	const shared = contacts?.flatMap((c) => c.devices ?? [])
	const sharedDevice = (id: string) => shared?.find((d) => d.id === id)
	const name = (id: string) =>
		contacts?.find((c) => c.id === id)?.name ??
		sharedDevice(id)?.name ??
		t('holding.unknownDevice')
	// The core announces the drop as a held change, so the list follows by itself.
	const drop = (id: string, forDevice: string) =>
		void client.dropHeld(id, forDevice).catch(fail)
	const face = (id: string): Contact => {
		const c = contacts?.find((contact) => contact.id === id)
		return c
			? { ...toFace(c), presence: undefined }
			: {
					name: name(id),
					seed: id,
					icon: deviceKind(sharedDevice(id)?.deviceKind),
				}
	}
	return (
		<>
			{showRoute && current && (
				<>
					<HeldRoute
						from={face(current.fromDevice)}
						to={face(current.forDevice)}
						size={current.size}
					/>
					<h2 className="mt-5 mb-3 px-1 font-bold">
						{t('holding.queue')}{' '}
						<span className="ms-1 rounded-full bg-muted px-2 py-1 text-primary text-sm tabular-nums">
							{items.length}
						</span>
					</h2>
				</>
			)}
			<ul
				className={cn(
					'm-0 flex list-none flex-col p-0',
					showRoute
						? 'gap-2'
						: 'divide-y divide-border/60 rounded-3xl bg-muted/60'
				)}
			>
				{items.map((h) => {
					const who = { from: name(h.fromDevice), to: name(h.forDevice) }
					return (
						<li
							key={`${h.id}-${h.forDevice}`}
							className={cn(
								'flex items-center justify-between',
								showRoute ? 'rounded-3xl bg-muted/60 pe-2' : 'gap-3 px-4 py-3',
								showRoute &&
									current === h &&
									'ring-2 ring-inset ring-primary bg-primary/10'
							)}
						>
							{showRoute ? (
								<button
									type="button"
									aria-pressed={current === h}
									onClick={() => select(key(h))}
									className="flex min-w-0 grow items-center gap-3 rounded-3xl p-3.5 text-start hover:bg-primary/5"
								>
									<ContactFace
										contact={face(h.fromDevice)}
										size={38}
										showLabel={false}
									/>
									<span className="min-w-0 grow">
										<strong className="block wrap-anywhere text-sm">
											{who.from} → {who.to}
										</strong>
										<span className="block text-muted-foreground text-xs wrap-anywhere">
											{t('holding.expiry', {
												date: new Date(h.expiresAtMs).toLocaleDateString(
													undefined,
													{ month: 'short', day: 'numeric' }
												),
											})}
											{h.copies[0] &&
												` · ${t('holding.copy', { holder: name(h.copies[0]) })}`}
										</span>
									</span>
									<strong className="text-sm tabular-nums">
										{formatFileSize(h.size)}
									</strong>
								</button>
							) : (
								<span className="min-w-0">
									<span className="block truncate text-sm">
										{t('holding.entry', who)}
									</span>
									<span className="block text-muted-foreground text-xs">
										{t('holding.expires', {
											size: formatFileSize(h.size),
											date: new Date(h.expiresAtMs).toLocaleDateString(),
										})}
									</span>
									{h.copies[0] && (
										<span className="block text-muted-foreground text-xs">
											{t('holding.copy', { holder: name(h.copies[0]) })}
										</span>
									)}
								</span>
							)}
							<Button
								size={showRoute ? 'icon' : 'sm'}
								variant={showRoute ? 'ghost' : 'outline'}
								className="rounded-full"
								aria-label={t('holding.dropLabel', who)}
								onClick={() => drop(h.id, h.forDevice)}
							>
								{showRoute ? <TrashIcon /> : t('holding.drop')}
							</Button>
						</li>
					)
				})}
			</ul>
		</>
	)
}

function SwitchCard({
	icon: Icon,
	label,
	hint,
	on,
	onChange,
}: {
	label: string
	icon: Icon
	hint?: string
	on: boolean
	onChange: (on: boolean) => void
}) {
	const id = useId()
	return (
		<label htmlFor={id} className="flex cursor-pointer items-center gap-3 py-4">
			<Icon
				aria-hidden
				className="size-6 shrink-0 text-primary"
				weight="duotone"
			/>
			<span className="min-w-0 grow">
				<span className="block font-semibold text-sm">{label}</span>
				{hint && (
					<span className="block text-muted-foreground text-xs">{hint}</span>
				)}
			</span>
			<Switch id={id} checked={on} onCheckedChange={onChange} />
		</label>
	)
}

function HeldRoute({
	from,
	to,
	size,
}: {
	from: Contact
	to: Contact
	size: number
}) {
	const { t } = useTranslation()
	const me = useMyDevice()
	const here = me?.name ?? t('holding.here')
	return (
		<div className="rounded-3xl bg-muted/60 p-5" aria-live="polite">
			<div className="mb-6 flex items-center gap-2">
				<ClockIcon
					aria-hidden
					className="size-5 shrink-0 text-warning-foreground"
					weight="duotone"
				/>
				<h2 className="grow font-extrabold wrap-anywhere">
					{t('holding.waiting', { name: to.name })}
				</h2>
				<strong className="text-muted-foreground text-sm tabular-nums">
					{formatFileSize(size)}
				</strong>
			</div>
			<SendRoute
				holderView
				stops={[
					{
						key: 'from',
						at: 'passed',
						face: from,
						name: from.name,
						note: t('holding.sent'),
					},
					{
						key: 'holder',
						at: 'now',

						name: here,
						note: t('holding.held'),
					},
					{
						key: 'to',
						at: 'ahead',
						face: to,
						name: to.name,
						note: t('holding.next'),
					},
				]}
			/>
			<p className="mt-4 border-t border-border/60 pt-4 text-center text-muted-foreground text-sm wrap-anywhere">
				{t('holding.delivery', { name: to.name })}
			</p>
		</div>
	)
}
