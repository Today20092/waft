import {
	ClipboardTextIcon,
	LinkBreakIcon,
	LinkIcon,
	LinkSimpleIcon,
} from '@phosphor-icons/react'
import { useEffect, useRef, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { TextMorph } from '@/components/motion/text-morph'
import { BrowserLinkNotes } from '@/components/sections/BrowserLinkNotes'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import {
	type Contact,
	ContactFace,
	LandedFace,
} from '@/components/sections/ContactFace'
import { ReportThis } from '@/components/sections/FeedbackSheet'
import { prepareSaveFolder } from '@/components/sections/prepareSaveFolder'
import { RecipientProgress } from '@/components/sections/RecipientProgress'
import { RelayHint } from '@/components/sections/RelayHint'
import { ShareLink } from '@/components/sections/ShareLink'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { TransferArt } from '@/components/sections/TransferArt'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import {
	describeError,
	errorMessage,
	type TransferId,
	useClient,
	useConflicts,
	useHistory,
	useSettings,
	useTransfers,
} from '@/core'
import { useKeptDownload } from '@/hooks/useKeptDownload'
import { useShare } from '@/hooks/useShare'
import { useTranslation } from '@/i18n'
import { partlySaved } from '@/i18n/outcome'
import { takesFiles } from '@/lib/app-link'
import {
	CAN_PICK_FOLDER,
	chooseSaveFolder,
	forgetDownload,
	forgetSaveFolder,
	saveAgain,
	saveFolderName,
} from '@/lib/browser-save'
import {
	asksBeforeStop,
	folderLabel,
	formatFileSize,
	itemsTitle,
	percent,
	runningStage,
} from '@/lib/format'
import { readClipboard } from '@/lib/invite'
import { IS_ANDROID, IS_IOS, IS_MOBILE, IS_TAURI, IS_WEB } from '@/lib/platform'

export function ReceivePage() {
	const { t } = useTranslation()
	const client = useClient()
	const { data: settings } = useSettings()
	// A `waft://` share link opened from outside arrives here filled in.
	const location = useLocation()
	const navigate = useNavigate()
	const link = (location.state as { link?: string } | null)?.link
	const [ticket, setTicket] = useState(link ?? '')
	// The link this screen opened with: shown as a welcome, not a raw ticket
	// in a text box, until the person chooses to type a different one.
	const [opened, setOpened] = useState(link)
	// Used once: going back or reloading must not fill it in again.
	useEffect(() => {
		if (!link) return
		setTicket(link)
		setOpened(link)
		navigate(location.pathname, { replace: true, state: null })
	}, [link, navigate, location.pathname])
	const welcome = !!opened && ticket === opened
	const [ownId, setId] = useState<TransferId>()
	const transfers = useTransfers()
	// Receives this screen let go of (Done, Cancel), so they don't come back.
	const dismissed = useRef(new Set<TransferId>())
	// Another tab unmounts this screen; a link or code receive still running
	// (or one through a request link) shows again when it comes back.
	const running = ownId
		? undefined
		: Object.values(transfers)
				.filter(
					(v) =>
						v.direction === 'receive' &&
						!v.outcome &&
						!dismissed.current.has(v.id) &&
						v.recipients.some((r) => r.kind === 'link' || r.kind === 'wormhole')
				)
				.sort((a, b) => b.startedAtMs - a.startedAtMs)[0]?.id
	// Kept once found, so its outcome shows here too.
	useEffect(() => {
		if (running) setId(running)
	}, [running])
	const id = ownId ?? running
	const [stopOpen, setStopOpen] = useState(false)
	const [error, setError] = useState<string | null>(null)
	const [webFolder, setWebFolder] = useState<string>()
	const saveTo = useRef<HTMLButtonElement>(null)
	useEffect(() => {
		if (IS_WEB) void saveFolderName().then(setWebFolder)
	}, [])
	const transfer = id ? transfers[id] : undefined
	const { data: history } = useHistory()
	const record = history?.find((record) => record.id === id)
	const savedTo = record?.savedTo
	const keptUntil = useKeptDownload(id)
	// A link names no device, so there is no sender to show here; offers from a
	// contact or a Nearby device show who sent them in the accept sheet.
	const sender: Contact = { name: t('receiveScreen.sender') }

	// A request link (#140) someone without Waft opens to send files here.
	const [asked, setAsked] = useState<{ url: string; expiresAtMs: number }>()
	const [asking, setAsking] = useState(false)
	const share = useShare()
	// One already open shows again, so it can be copied again (it still works).
	useEffect(() => {
		if (IS_WEB) return
		void client.requestLink().then(
			(open) => open && setAsked(open),
			() => {}
		)
	}, [client])
	const askForFiles = async () => {
		setAsking(true)
		try {
			setAsked(await client.createRequestLink())
		} catch (e) {
			setError(errorMessage(e))
		} finally {
			setAsking(false)
		}
	}
	const askButton = useRef<HTMLButtonElement>(null)
	const stopAsking = async () => {
		try {
			await client.stopRequestLink()
			setAsked(undefined)
			// The Stop button goes away; keep focus where the next step is.
			requestAnimationFrame(() => askButton.current?.focus())
		} catch (e) {
			setError(errorMessage(e))
		}
	}

	// One receive per tap: a double tap or a second Enter must not start two.
	const [starting, setStarting] = useState(false)
	const receive = async () => {
		if (starting) return
		setStarting(true)
		void prepareSaveFolder()
		try {
			setId(
				await client.receive(
					{ ticket: ticket.trim() },
					IS_WEB ? { kind: 'browser' } : { kind: 'downloadDir' }
				)
			)
		} catch (e) {
			setError(errorMessage(e))
		} finally {
			setStarting(false)
		}
	}
	// A link that takes files belongs on the Send screen.
	const sendsThere = takesFiles(ticket)
	const go = () =>
		sendsThere
			? navigate(IS_WEB ? '/request' : '/', {
					state: { request: ticket.trim() },
				})
			: void receive()
	const reset = () => {
		if (id) dismissed.current.add(id)
		setId(undefined)
		setTicket('')
		setOpened(undefined)
		// Done with it: the download's copy in the browser can go.
		if (IS_WEB && id) forgetDownload(id)
	}
	// Same link again: nobody has to find and open it a second time.
	const retry = () => {
		setId(undefined)
		void receive()
	}
	// Cancel was pressed: the screen stays until the core says how it ended,
	// since a save that was done by then still counts (#587).
	const [stopping, setStopping] = useState<TransferId>()
	const cancel = () => {
		if (!id) return
		setStopping(id)
		client.cancelTransfer(id).catch(() => setStopping(undefined))
	}
	const ended = stopping === id ? transfer?.outcome : undefined
	const keptSome = transfer && partlySaved(transfer.results)
	// biome-ignore lint/correctness/useExhaustiveDependencies: once, when the cancelled receive ends
	useEffect(() => {
		if (!ended) return
		setStopping(undefined)
		if (ended.kind !== 'cancelled' || keptSome) return
		reset()
		toastManager.add({ title: t('outcome.cancelled'), type: 'info' })
	}, [ended])
	const conflicts = useConflicts()
	const chooseFolder = async () => {
		if (IS_WEB) {
			const name = await chooseSaveFolder()
			if (name) setWebFolder(name)
			return
		}
		try {
			const path = await client.pickFolder()
			if (path)
				await client.patchSettings({ downloadDir: { kind: 'path', path } })
		} catch (e) {
			setError(errorMessage(e))
		}
	}
	const open = (path: string) =>
		client.revealInFolder(path).catch((e) =>
			toastManager.add({
				title: t('receiveScreen.openFailed'),
				description: errorMessage(e),
				type: 'error',
			})
		)
	const folder = IS_WEB
		? (webFolder ?? t('receiveScreen.downloads'))
		: settings?.downloadDir.kind === 'path'
			? folderLabel(settings.downloadDir.path)
			: t('receiveScreen.downloads')

	// Receive outcomes arrive through `alertDialog`, including which files were
	// renamed after the user chose keep both. The choice itself is asked before
	// writing by ReceiveConflictSheet (mounted in ReceiverProvider).
	const notice = (
		<Drawer
			open={error != null}
			onOpenChange={(open) => {
				if (!open) setError(null)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('errors.receiveFailed')}</DrawerTitle>
					<DrawerDescription className="whitespace-pre-line">
						{error}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" onClick={() => setError(null)}>
						{t('ok')}
					</Button>
					{error && (
						<ReportThis
							what="receive"
							error={error}
							onOpen={() => setError(null)}
						/>
					)}
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)

	if (!id) {
		return (
			<ScreenShell
				title={t('receiveScreen.title')}
				nav="receive"
				// Hidden until there's a link or code: a greyed-out button shouldn't be the loudest thing here.
				action={
					ticket.trim() && (
						<Button size="lg" disabled={starting} onClick={go}>
							{t(
								sendsThere ? 'receiveScreen.sendThere' : 'receiveScreen.receive'
							)}
						</Button>
					)
				}
			>
				{welcome && (
					<section className="flex flex-col items-center gap-3 py-4 text-center">
						<ContactFace contact={sender} size={80} showLabel={false} />
						<h2 className="font-semibold text-lg">
							{t('receiveScreen.linkTitle')}
						</h2>
						<p className="max-w-sm text-muted-foreground text-sm">
							{t('receiveScreen.linkBody')}
						</p>
					</section>
				)}

				{IS_IOS && (
					<StatusNotice tone="info" title={t('receiveScreen.iosTitle')}>
						{t('receiveScreen.iosBody')}
					</StatusNotice>
				)}
				{/* The iOS app always saves into its own folder in the Files app. */}
				{((IS_TAURI && !IS_IOS) || (IS_WEB && CAN_PICK_FOLDER)) && (
					<div className="flex flex-col items-center gap-2 rounded-3xl bg-muted/60 px-3.5 py-4.5 text-center">
						{!welcome && <TransferArt direction="receive" />}
						<p
							id="receive-folder"
							className="max-w-full font-bold tracking-tight [overflow-wrap:anywhere]"
						>
							{t('receiveScreen.saveTo')} <bdi>{folder}</bdi>
						</p>
						<Button
							render={<button type="button" ref={saveTo} />}
							variant="ghost"
							aria-describedby="receive-folder"
							className="font-semibold text-primary"
							onClick={() => void chooseFolder()}
						>
							{t('receiveScreen.changeFolder')}
						</Button>
						{webFolder && (
							<Button
								size="lg"
								variant="ghost"
								className="self-center rounded-full"
								onClick={() => {
									void forgetSaveFolder()
									setWebFolder(undefined)
									// This button is going away; keep focus on the choice.
									saveTo.current?.focus()
								}}
							>
								{t('receiveScreen.useDownloads')}
							</Button>
						)}
					</div>
				)}
				{welcome ? (
					<Button
						variant="ghost"
						size="sm"
						className="self-center rounded-full text-muted-foreground"
						onClick={() => setTicket('')}
					>
						{t('receiveScreen.otherLink')}
					</Button>
				) : (
					<section className="grid grid-cols-1 gap-3.5 rounded-3xl bg-muted/60 px-4 py-4.5">
						<h2 className="font-semibold">{t('receiveScreen.pasteTitle')}</h2>
						<div className="flex gap-2">
							<Input
								className="min-h-11 min-w-0 items-center rounded-full"
								value={ticket}
								onValueChange={(value) => setTicket(value)}
								placeholder={t('receiveScreen.placeholder')}
								aria-label={t('receiveScreen.linkLabel')}
								enterKeyHint="go"
								autoCapitalize="off"
								autoCorrect="off"
								spellCheck={false}
								onKeyDown={(e) => {
									if (e.key === 'Enter' && ticket.trim()) go()
								}}
							/>
							{!ticket && (
								<Button
									variant="outline"
									className="min-h-11 shrink-0 rounded-full"
									onClick={async () => {
										const text = await readClipboard()
										if (text) setTicket(text.trim())
										else
											toastManager.add({
												title: t('receiveScreen.clipboardEmpty'),
												type: 'info',
											})
									}}
								>
									<ClipboardTextIcon aria-hidden className="text-primary" />
									{t('contacts.add.paste')}
								</Button>
							)}
						</div>
						<p
							role="status"
							className="m-0 text-muted-foreground text-sm empty:hidden"
						>
							{sendsThere && t('receiveScreen.sendThereNote')}
						</p>
					</section>
				)}
				<BrowserLinkNotes
					direction="download"
					link={welcome ? opened : undefined}
				/>
				{/* A browser can't take sends once its tab closes: the apps make these. */}
				{!IS_WEB && (
					<section className="grid grid-cols-1 gap-3.5 rounded-3xl bg-muted/60 px-4 py-4.5">
						<h2 className="flex items-center gap-2 font-semibold">
							<LinkSimpleIcon
								aria-hidden
								weight="duotone"
								className="size-5.5 text-primary"
							/>
							{t('receiveScreen.askTitle')}
						</h2>
						{asked ? (
							<>
								<ShareLink
									url={asked.url}
									onShare={share ? () => share(asked.url) : undefined}
									expiresAtMs={asked.expiresAtMs}
									note={t('receiveScreen.askNote')}
								/>
								<Button
									size="lg"
									variant="outline"
									className="rounded-full"
									onClick={() => void stopAsking()}
								>
									<LinkBreakIcon />
									{t('receiveScreen.stopLink')}
								</Button>
							</>
						) : (
							<>
								<p className="text-muted-foreground text-sm">
									{t('receiveScreen.askHint')}
								</p>
								<Button
									render={<button type="button" ref={askButton} />}
									size="lg"
									variant="secondary"
									className="rounded-full"
									disabled={asking}
									onClick={() => void askForFiles()}
								>
									<LinkIcon />
									{t('receiveScreen.askButton')}
								</Button>
							</>
						)}
					</section>
				)}
				{!IS_WEB && !welcome && (
					<p className="text-center text-muted-foreground text-sm">
						{t('receiveScreen.arrive')}
					</p>
				)}
				{notice}
			</ScreenShell>
		)
	}

	if (transfer?.outcome) {
		const outcome = transfer.outcome
		const stopped = outcome.kind !== 'completed'
		const failed = outcome.kind === 'failed' ? outcome.error : undefined
		return (
			<ScreenShell
				title={t(
					failed
						? 'receiveScreen.failed'
						: stopped
							? 'receiveScreen.stopped'
							: 'receiveScreen.received'
				)}
				nav="receive"
				action={
					<>
						<Button size="lg" variant="secondary" onClick={reset}>
							<TextMorph as="span" className="w-full text-center">
								{t('receiveScreen.done')}
							</TextMorph>
						</Button>
						{failed && ticket.trim() && (
							<Button size="lg" disabled={starting} onClick={retry}>
								{t('receiveScreen.tryAgain')}
							</Button>
						)}
						{/* A browser may block a download that starts long after the tap (#482). */}
						{IS_WEB && keptUntil && (
							<Button size="lg" onClick={() => saveAgain(id)}>
								{t('receiveScreen.saveAgain')}
							</Button>
						)}
						{/* The record can land after the outcome: hold its place, so Done keeps its size. */}
						{!IS_WEB && (savedTo || (!stopped && !record)) && (
							<Button
								size="lg"
								disabled={!savedTo}
								onClick={() => savedTo && void open(savedTo)}
							>
								{/* Android has no "reveal": it opens the file or its folder. */}
								{t(
									IS_ANDROID
										? 'receiveScreen.open'
										: IS_IOS
											? 'receiveScreen.showInFiles'
											: 'receiveScreen.showInFolder'
								)}
							</Button>
						)}
					</>
				}
			>
				<div className="flex justify-center py-4">
					{/* A full ring says it all arrived: only a finished receive gets one. */}
					{stopped ? (
						<ContactFace contact={sender} size={80} showLabel={false} />
					) : (
						<LandedFace ring contact={sender} size={80} showLabel={false} />
					)}
				</div>
				<p className="text-center text-sm">
					{itemsTitle(transfer.items)} · {formatFileSize(transfer.total)}
				</p>
				{stopped && keptSome && (
					<p className="text-center text-muted-foreground text-sm">
						{keptSome}
					</p>
				)}
				{IS_WEB && !stopped && (keptUntil || record) && (
					<div className="mx-auto flex max-w-sm flex-col gap-2 text-center text-muted-foreground text-sm">
						{savedTo ? (
							<p>{t('receiveScreen.savedTo', { name: savedTo })}</p>
						) : keptUntil ? (
							<>
								<p>{t('receiveScreen.downloadRequested')}</p>
								<p>{t('receiveScreen.keptUntil', { time: keptUntil })}</p>
							</>
						) : (
							<p>{t('receiveScreen.notKept')}</p>
						)}
					</div>
				)}
				{failed && (
					<>
						<StatusNotice tone="error" title={describeError(failed)} />
						<div className="flex justify-center">
							<ReportThis what="receive" error={failed} />
						</div>
					</>
				)}
				<BrowserLinkNotes
					direction="download"
					link={welcome ? opened : undefined}
				/>
				{notice}
			</ScreenShell>
		)
	}

	const p = transfer
	// Until the sender says what's coming, there is nothing to name or count.
	const row = p
		? runningStage(
				{ ...p, cancelling: p.cancelling || stopping === id },
				conflicts?.some((c) => c.transfer === p.id)
			)
		: { stage: 'asking' as const, status: t('receiver.connectingToSender') }
	const value =
		p && row.stage !== 'finishing' ? percent(p.done, p.total) : p ? 100 : 0
	const said =
		row.status ??
		(p && `${formatFileSize(p.done)} / ${formatFileSize(p.total)}`)
	return (
		<ScreenShell
			title={t('receiveScreen.receiving')}
			nav="receive"
			action={
				<Button
					size="lg"
					variant="ghost"
					// Not `disabled`, which would drop keyboard focus.
					aria-disabled={stopping === id}
					className="aria-disabled:opacity-64"
					onClick={() => {
						if (stopping === id) return
						if (p && asksBeforeStop(p)) setStopOpen(true)
						else cancel()
					}}
				>
					<TextMorph as="span" className="w-full text-center">
						{t('cancel')}
					</TextMorph>
				</Button>
			}
		>
			{IS_IOS && (
				<StatusNotice tone="info" title={t('receiveScreen.iosTitle')}>
					{t('receiveScreen.iosBody')}
				</StatusNotice>
			)}
			<ConfirmSheet
				open={stopOpen}
				onOpenChange={setStopOpen}
				title={t('receiveScreen.stopTitle')}
				body={t('receiveScreen.stopBody')}
				action={t('receiveScreen.stopReceive')}
				dismiss={t('receiveScreen.keepReceiving')}
				onConfirm={cancel}
			/>
			<RecipientProgress
				recipients={[
					{
						contact: sender,
						value,
						stage: row.stage,
						status: said ?? '',
						// Its own line, so a long name can't push the stage off a phone.
						hint: p?.items.length ? itemsTitle(p.items) : undefined,
					},
				]}
			/>
			<BrowserLinkNotes direction="download" active />
			{/* A browser always uses the relay; on a desktop a firewall can force it, and Fix helps. */}
			{IS_TAURI &&
				!IS_MOBILE &&
				row.stage === 'moving' &&
				p?.route === 'relay' && <RelayHint />}
			{notice}
		</ScreenShell>
	)
}
