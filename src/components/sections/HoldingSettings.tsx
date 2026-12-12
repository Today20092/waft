import { ArrowRightIcon } from '@phosphor-icons/react'
import { useEffect, useId, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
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
} from '@/core'
import { type MessageKey, useTranslation } from '@/i18n'
import { HOLD_SENDS, markAnswered } from '@/lib/answered'
import { formatFileSize } from '@/lib/format'
import { ConfirmSheet } from './ConfirmSheet'
import { StatusNotice } from './StatusNotice'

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

			{settings.holdTurnedOnBy && (
				<p className="m-0 px-1 text-muted-foreground text-xs">
					{t('holding.turnedOnBy', { name: settings.holdTurnedOnBy })}
				</p>
			)}
			<div className="grid gap-3 sm:grid-cols-2">
				<SwitchCard
					label={t('holding.myDevices')}
					hint={t('holding.myDevicesHint')}
					on={settings.holdForMyDevices}
					onChange={(on) => {
						// Chosen here: the offer to turn it on has its answer.
						markAnswered(HOLD_SENDS)
						patch({ holdForMyDevices: on })
					}}
				/>
				<SwitchCard
					label={t('holding.contacts')}
					hint={t('holding.contactsHint')}
					on={settings.holdForContacts}
					onChange={(on) => patch({ holdForContacts: on })}
				/>
			</div>
			{settings.holdForMyDevices && (
				<SwitchCard
					label={t('holding.rightAway')}
					hint={t('holding.rightAwayHint')}
					on={settings.holdRightAway}
					onChange={(on) => patch({ holdRightAway: on })}
				/>
			)}
			<p className="m-0 px-1 text-muted-foreground text-xs">
				{t('holding.strangers')}
			</p>

			<div className="flex flex-col divide-y divide-border/60 rounded-3xl bg-muted/60">
				<NumberRow
					label={t('holding.limit')}
					hint={
						freeGb === undefined
							? t('holding.limitHintUnknown')
							: freeGb < 1
								? t('holding.limitHintFull')
								: t('holding.limitHint', { max: freeGb })
					}
					unit="GB"
					value={toGb(settings.holdLimitBytes)}
					min={1}
					max={maxGb}
					onCommit={(gb) => patch({ holdLimitBytes: gb * GB })}
				/>
				<NumberRow
					label={t('holding.keepFor')}
					hint={t('holding.keepForHint')}
					unit={t('holding.days')}
					value={settings.holdKeepDays}
					min={1}
					max={30}
					onCommit={(days) => patch({ holdKeepDays: days })}
				/>
				<div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
					<span className="min-w-0">
						<span className="block text-sm">{t('holding.folder')}</span>
						<span className="block break-all text-muted-foreground text-xs">
							{folder}
						</span>
					</span>
					<span className="flex gap-2">
						{settings.heldDir && (
							<Button
								size="sm"
								variant="ghost"
								className="rounded-full"
								disabled={moving}
								onClick={() => setMoveTo(null)}
							>
								{t('holding.folderReset')}
							</Button>
						)}
						<Button
							size="sm"
							variant="outline"
							className="rounded-full"
							disabled={moving}
							onClick={() => void chooseFolder()}
						>
							{moving ? t('holding.folderMoving') : t('holding.folderChange')}
						</Button>
					</span>
				</div>
				<div className="px-4 py-3.5">
					<p className="m-0 text-sm">
						{t('holding.usage', {
							used: formatFileSize(holding.usedBytes),
							limit: toGb(settings.holdLimitBytes),
						})}
					</p>
					<progress
						className="mt-2 h-1.5 w-full appearance-none overflow-hidden rounded-full bg-muted [&::-moz-progress-bar]:bg-primary [&::-webkit-progress-bar]:bg-muted [&::-webkit-progress-value]:bg-primary"
						value={holding.usedBytes}
						max={settings.holdLimitBytes}
						aria-label={t('holding.limit')}
					/>
				</div>
			</div>

			<section className="flex flex-col gap-2">
				<h3 className="m-0 px-1 font-medium text-sm">{t('holding.held')}</h3>
				{holding.items.length === 0 ? (
					<p className="m-0 px-1 text-muted-foreground text-sm">
						{t('holding.empty')}
					</p>
				) : (
					<HeldList items={holding.items} />
				)}
			</section>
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
export function HeldList({ items }: { items: Holding['items'] }) {
	const { t } = useTranslation()
	const client = useClient()
	const fail = useFail()
	const { data: contacts } = useContacts()
	// A contact's device I'm not paired with is named in the devices they shared.
	const name = (id: string) =>
		(
			contacts?.find((c) => c.id === id) ??
			contacts?.flatMap((c) => c.devices ?? []).find((d) => d.id === id)
		)?.name ?? t('holding.unknownDevice')
	// The core announces the drop as a held change, so the list follows by itself.
	const drop = (id: string, forDevice: string) =>
		void client.dropHeld(id, forDevice).catch(fail)
	return (
		<ul className="m-0 flex list-none flex-col divide-y divide-border/60 rounded-3xl bg-muted/60 p-0">
			{items.map((h) => {
				const who = { from: name(h.fromDevice), to: name(h.forDevice) }
				return (
					<li
						key={`${h.id}-${h.forDevice}`}
						className="flex items-center justify-between gap-3 px-4 py-3"
					>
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
						<Button
							size="sm"
							variant="outline"
							className="rounded-full"
							aria-label={t('holding.dropLabel', who)}
							onClick={() => drop(h.id, h.forDevice)}
						>
							{t('holding.drop')}
						</Button>
					</li>
				)
			})}
		</ul>
	)
}

function SwitchCard({
	label,
	hint,
	on,
	onChange,
}: {
	label: string
	hint: string
	on: boolean
	onChange: (on: boolean) => void
}) {
	const id = useId()
	return (
		<label
			htmlFor={id}
			className="flex cursor-pointer items-start justify-between gap-4 rounded-3xl border border-border/60 bg-muted/60 p-4 has-data-checked:border-primary"
		>
			<span className="min-w-0">
				<span className="block font-medium">{label}</span>
				<span className="block text-muted-foreground text-sm">{hint}</span>
			</span>
			<Switch id={id} checked={on} onCheckedChange={onChange} />
		</label>
	)
}

/** A number saved on blur or Enter; an out-of-range value snaps back. */
function NumberRow({
	label,
	hint,
	unit,
	value,
	min,
	max,
	onCommit,
}: {
	label: string
	hint: string
	unit: string
	value: number
	min: number
	max: number
	onCommit: (value: number) => void
}) {
	const id = useId()
	const [draft, setDraft] = useState(String(value))
	useEffect(() => setDraft(String(value)), [value])
	const commit = () => {
		const n = Number(draft)
		if (Number.isInteger(n) && n >= min && n <= max) {
			if (n !== value) onCommit(n)
		} else setDraft(String(value))
	}
	return (
		<div className="flex items-center justify-between gap-3 px-4 py-3.5">
			<label htmlFor={id} className="min-w-0">
				<span className="block font-medium text-sm">{label}</span>
				<span className="block text-muted-foreground text-xs">{hint}</span>
			</label>
			<span className="flex shrink-0 items-center gap-2 text-sm">
				<Input
					id={id}
					type="number"
					inputMode="numeric"
					min={min}
					max={max}
					step={1}
					value={draft}
					onChange={(e) => setDraft(e.currentTarget.value)}
					onBlur={commit}
					onKeyDown={(e) => e.key === 'Enter' && commit()}
					className="w-20 rounded-xl"
				/>
				{unit}
			</span>
		</div>
	)
}
