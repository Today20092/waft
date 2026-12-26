import { PlugsConnectedIcon, ShieldCheckIcon } from '@phosphor-icons/react'
import { useEffect, useId, useState } from 'react'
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
	type AppToken,
	errorMessage,
	type NewAppToken,
	useClient,
	useSettings,
} from '@/core'
import { useTranslation } from '@/i18n'
import { folderLabel } from '@/lib/format'
import { IS_IOS, IS_MAC, IS_MOBILE, openInBrowser } from '@/lib/platform'
import { ConfirmSheet } from './ConfirmSheet'
import { type Setting, SettingsList } from './SettingsList'
import { ShareLink } from './ShareLink'
import { AppAccessArt } from './TransferArt'

const DAY = 86_400_000
const LASTS = { once: DAY, month: 30 * DAY, always: undefined } as const
type Lasts = keyof typeof LASTS

/** One line on what a token allows, for its row. */
function useDetail() {
	const { t } = useTranslation()
	return ({ access, ask, expiresAtMs, maxUses, uses }: AppToken) =>
		[
			access.kind === 'fetch'
				? t('appAccess.fetches', { path: access.path })
				: t('appAccess.sendsTo', {
						folder: access.folder
							? folderLabel(access.folder)
							: t('receiveScreen.downloads'),
					}),
			ask && t('appAccess.asks'),
			maxUses != null && uses >= maxUses
				? t('appAccess.usedUp')
				: expiresAtMs == null
					? undefined
					: expiresAtMs <= Date.now()
						? t('appAccess.expired')
						: t('appAccess.until', {
								date: new Date(expiresAtMs).toLocaleDateString(undefined, {
									dateStyle: 'medium',
								}),
							}),
		]
			.filter(Boolean)
			.join(' · ')
}

/** The programs allowed in, each with a way to take it back. */
export function AppTokenList({
	tokens,
	onRemove,
}: {
	tokens: AppToken[]
	onRemove: (token: AppToken) => void
}) {
	const { t } = useTranslation()
	const detail = useDetail()
	return (
		<ul className="m-0 flex list-none flex-col divide-y divide-border/60 rounded-3xl bg-muted/60 p-0">
			{tokens.map((token) => (
				<li
					key={token.id}
					className="flex items-center justify-between gap-3 px-4 py-3"
				>
					<span className="min-w-0">
						<span className="block wrap-anywhere font-medium text-sm">
							{token.label}
						</span>
						<span className="block wrap-anywhere text-muted-foreground text-xs">
							{detail(token)}
						</span>
					</span>
					<Button
						size="sm"
						variant="outline"
						className="shrink-0 rounded-full"
						aria-label={t('appAccess.removeLabel', { name: token.label })}
						onClick={() => onRemove(token)}
					>
						{t('appAccess.remove')}
					</Button>
				</li>
			))}
		</ul>
	)
}

/** Which app, what it may do and for how long. */
export function AllowAppForm({
	id,
	onAllow,
}: {
	/** The form's id, for a submit button outside it. */
	id: string
	onAllow: (token: NewAppToken) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [label, setLabel] = useState('')
	const [missing, setMissing] = useState<'label' | 'path'>()
	const [kind, setKind] = useState('send')
	const [folder, setFolder] = useState<string | null>(null)
	const [path, setPath] = useState<string>()
	const [ask, setAsk] = useState(true)
	const [lasts, setLasts] = useState<Lasts>('month')
	const note = useId()
	const fetches = kind === 'fetch'

	const pick = async (what: 'folder' | 'files') => {
		const picked = await (what === 'folder'
			? client.pickFolder()
			: client.pickFiles(false).then((files) => files[0])
		).catch(() => null)
		const at =
			typeof picked === 'string'
				? picked
				: picked?.source.kind === 'path'
					? picked.source.path
					: undefined
		if (!at) return
		if (!fetches) return setFolder(at)
		setPath(at)
		setMissing(undefined)
	}

	const rows: Setting[] = [
		// A phone app can't read a path again later, so it shares nothing this way.
		...(IS_MOBILE
			? []
			: [
					{
						kind: 'choice',
						label: t('appAccess.may'),
						value: kind,
						options: [
							{ value: 'send', label: t('appAccess.maySend') },
							{ value: 'fetch', label: t('appAccess.mayFetch') },
						],
						onChange: setKind,
					} satisfies Setting,
				]),
		...(fetches || IS_IOS
			? []
			: [
					{
						kind: 'value',
						label: t('appAccess.folder'),
						value: folder ? folderLabel(folder) : t('receiveScreen.downloads'),
						onClick: () => void pick('folder'),
					} satisfies Setting,
				]),
		...(fetches
			? []
			: [
					{
						kind: 'toggle',
						label: t('appAccess.askFirst'),
						description: t(
							ask ? 'appAccess.askFirstOn' : 'appAccess.askFirstOff'
						),
						on: ask,
						onChange: setAsk,
					} satisfies Setting,
				]),
		{
			kind: 'choice',
			label: t('appAccess.lasts'),
			value: lasts,
			options: [
				{ value: 'once', label: t('appAccess.lastsOnce') },
				{ value: 'month', label: t('appAccess.lastsMonth') },
				{ value: 'always', label: t('appAccess.lastsAlways') },
			],
			onChange: (value) => setLasts(value as Lasts),
		},
	]

	return (
		<form
			id={id}
			noValidate
			className="flex flex-col gap-4"
			onSubmit={(e) => {
				e.preventDefault()
				if (!label.trim()) return setMissing('label')
				if (fetches && !path) return setMissing('path')
				const forMs = LASTS[lasts]
				onAllow({
					label: label.trim(),
					access:
						fetches && path
							? { kind: 'fetch', path }
							: { kind: 'send', folder },
					ask: !fetches && ask,
					expiresAtMs: forMs ? Date.now() + forMs : null,
					maxUses: lasts === 'once' ? 1 : null,
				})
			}}
		>
			{/* biome-ignore lint/a11y/noLabelWithoutControl: Input renders the control inside */}
			<label className="flex flex-col gap-2">
				<span className="font-medium text-sm">{t('appAccess.which')}</span>
				<Input
					className="rounded-full"
					value={label}
					maxLength={60}
					autoComplete="off"
					placeholder={t('appAccess.whichExample')}
					aria-invalid={missing === 'label'}
					aria-describedby={missing === 'label' ? note : undefined}
					onValueChange={(value) => {
						setLabel(value)
						setMissing(undefined)
					}}
				/>
			</label>
			<SettingsList rows={rows} />
			{fetches && (
				<div className="flex flex-col gap-2">
					<p className="m-0 wrap-anywhere text-sm">
						{path ?? t('appAccess.nothingPicked')}
					</p>
					<div className="flex gap-2 *:rounded-full">
						<Button
							type="button"
							variant="secondary"
							onClick={() => void pick('files')}
						>
							{t('appAccess.pickFile')}
						</Button>
						<Button
							type="button"
							variant="secondary"
							onClick={() => void pick('folder')}
						>
							{t('appAccess.pickFolder')}
						</Button>
					</div>
				</div>
			)}
			<div className="flex items-center gap-3 rounded-3xl bg-muted p-4 text-sm">
				<ShieldCheckIcon
					aria-hidden
					className="size-8 shrink-0 text-primary"
					weight="duotone"
				/>
				<div className="min-w-0 wrap-anywhere">
					<strong>
						{label.trim() || t('appAccess.allow')} ·{' '}
						{fetches
							? path
								? t('appAccess.fetches', { path })
								: t('appAccess.nothingPicked')
							: t('appAccess.sendsTo', {
									folder: folder
										? folderLabel(folder)
										: t('receiveScreen.downloads'),
								})}
					</strong>
					<p className="text-muted-foreground">
						{t(
							lasts === 'once'
								? 'appAccess.lastsOnce'
								: lasts === 'month'
									? 'appAccess.lastsMonth'
									: 'appAccess.lastsAlways'
						)}
						{!fetches &&
							` · ${t(ask ? 'appAccess.askPreview' : 'appAccess.autoPreview')}`}
					</p>
				</div>
			</div>
			<p
				id={note}
				role="alert"
				className="m-0 text-destructive-foreground text-sm empty:hidden"
			>
				{missing &&
					t(
						missing === 'label'
							? 'appAccess.whichMissing'
							: 'appAccess.pathMissing'
					)}
			</p>
		</form>
	)
}

/** The new link, shown this once. */
type MadeLink = { link: string; legacyLink: string; name: string }

export function AppLink({ link, legacyLink, name }: MadeLink) {
	const { t } = useTranslation()
	const [legacy, setLegacy] = useState(false)
	return (
		<div className="flex flex-col gap-3">
			<p className="m-0 text-sm">{t('appAccess.linkBody', { name })}</p>
			<ShareLink
				key={String(legacy)}
				url={legacy ? legacyLink : link}
				note={t('appAccess.linkSecret')}
			/>
			<Button
				variant={legacy ? 'secondary' : 'outline'}
				type="button"
				aria-pressed={legacy}
				onClick={() => setLegacy(!legacy)}
			>
				{t('appAccess.legacyLink')}
			</Button>
		</div>
	)
}

/**
 * Whether programs on this Mac may send as the user (ADR 0023). The other way
 * round from the links above it, which let one program send files here.
 */
export function AppsMaySend({
	on,
	onChange,
}: {
	on: boolean
	onChange: (on: boolean) => void
}) {
	const { t } = useTranslation()
	return (
		<SettingsList
			label={t('appAccess.sendOutTitle')}
			rows={[
				{
					kind: 'toggle',
					label: t('appAccess.sendOut'),
					description: t('appAccess.sendOutHint'),
					on,
					onChange,
				},
			]}
		/>
	)
}

function SendOut({ onError }: { onError: (error: unknown) => void }) {
	const client = useClient()
	const settings = useSettings().data
	return (
		settings && (
			<AppsMaySend
				on={settings.appsMaySend}
				onChange={(on) =>
					void client.patchSettings({ appsMaySend: on }).catch(onError)
				}
			/>
		)
	)
}

/** What programs that aren't Waft may do with this device: list, allow, remove. */
export function AppAccessSettings() {
	const { t } = useTranslation()
	const client = useClient()
	const form = useId()
	const [tokens, setTokens] = useState<AppToken[]>()
	const [allowing, setAllowing] = useState(false)
	const [busy, setBusy] = useState(false)
	const [made, setMade] = useState<MadeLink>()
	const [removing, setRemoving] = useState<AppToken>()
	const fail = (e: unknown) =>
		toastManager.add({
			title: t('contacts.failed'),
			description: errorMessage(e),
			type: 'error',
		})
	const load = () => client.listAppTokens().then(setTokens).catch(fail)
	// biome-ignore lint/correctness/useExhaustiveDependencies: once; every change here loads again
	useEffect(() => void load(), [client])

	const allow = async (token: NewAppToken) => {
		setBusy(true)
		try {
			const { link, legacyLink } = await client.createAppToken(token)
			setMade({ link, legacyLink, name: token.label })
			await load()
		} catch (e) {
			fail(e)
		} finally {
			setBusy(false)
		}
	}
	const close = () => {
		setAllowing(false)
		setMade(undefined)
	}

	return (
		<div className="flex flex-col gap-4">
			<div className="grid gap-2 rounded-3xl bg-muted/60 p-4 text-center">
				<AppAccessArt />
				<h2 className="font-extrabold text-lg tracking-tight">
					{t(IS_MOBILE ? 'appAccess.preview' : 'appAccess.previewDesktop')}
				</h2>
				<p className="m-0 text-muted-foreground text-sm">
					{t('appAccess.intro')}{' '}
					<button
						type="button"
						className="text-foreground underline underline-offset-4"
						onClick={() => void openInBrowser('https://usewaft.app/peerdrop')}
					>
						{t('appAccess.learn')}
					</button>
				</p>
			</div>
			{tokens && tokens.length > 0 && (
				<AppTokenList tokens={tokens} onRemove={setRemoving} />
			)}
			{tokens?.length === 0 && (
				<p className="m-0 text-sm">{t('appAccess.none')}</p>
			)}
			<Button
				size="lg"
				className="w-full rounded-full"
				onClick={() => setAllowing(true)}
			>
				<PlugsConnectedIcon aria-hidden />
				{t('appAccess.allow')}
			</Button>
			{IS_MAC && <SendOut onError={fail} />}
			<Drawer open={allowing} onOpenChange={(open) => !open && close()}>
				<DrawerPopup showBar>
					<DrawerHeader>
						<DrawerTitle>
							{made ? t('appAccess.linkTitle') : t('appAccess.allow')}
						</DrawerTitle>
					</DrawerHeader>
					<DrawerPanel>
						{made ? (
							<AppLink {...made} />
						) : (
							<AllowAppForm id={form} onAllow={(token) => void allow(token)} />
						)}
					</DrawerPanel>
					<DrawerFooter className="*:rounded-full">
						{made ? (
							<Button size="lg" onClick={close}>
								{t('appAccess.done')}
							</Button>
						) : (
							<Button size="lg" type="submit" form={form} disabled={busy}>
								{t('appAccess.makeLink')}
							</Button>
						)}
					</DrawerFooter>
				</DrawerPopup>
			</Drawer>
			<ConfirmSheet
				open={removing !== undefined}
				onOpenChange={(open) => !open && setRemoving(undefined)}
				title={t('appAccess.removeTitle', { name: removing?.label ?? '' })}
				body={t('appAccess.removeBody')}
				action={t('appAccess.remove')}
				onConfirm={() =>
					removing &&
					void client.revokeAppToken(removing.id).then(load).catch(fail)
				}
			/>
		</div>
	)
}
