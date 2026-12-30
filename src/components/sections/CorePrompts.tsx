import { useEffect, useRef, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	useClient,
	useContacts,
	useCoreEvents,
	useNearby,
	usePrompts,
	useSettings,
} from '@/core'
import { afterSheets } from '@/hooks/useBackToClose'
import { useTranslation } from '@/i18n'
import { saveFolderName } from '@/lib/browser-save'
import { folderLabel, itemsTitle, offerFace } from '@/lib/format'
import { IS_MOBILE, IS_TAURI, IS_WEB } from '@/lib/platform'
import { IncomingRequestSheet } from './IncomingRequestSheet'
import { PairRequestSheet } from './PairRequestSheet'
import { prepareSaveFolder } from './prepareSaveFolder'
import { ReceiveConflictSheet } from './ReceiveConflictSheet'

/** The sheets for the core's questions, on every screen. One at a time. */
export function CorePrompts() {
	const { t } = useTranslation()
	const location = useLocation()
	const prompts = usePrompts(location.state?.prompt, location.key)
	const client = useClient()
	const navigate = useNavigate()
	const contacts = useContacts().data ?? []
	const nearby = useNearby().data ?? []
	const settings = useSettings().data

	// The accepted offer to show, once nothing is asked: a page opened under a
	// question would take its Back.
	const [accepted, setAccepted] = useState<string>()
	const asking = !!(prompts.offer || prompts.pair || prompts.conflict)
	useEffect(() => {
		if (!accepted || asking) return
		setAccepted(undefined)
		afterSheets(() => navigate('/history', { state: { row: accepted } }))
	}, [accepted, asking, navigate])
	/** Shows how the accepted offer goes, unless another one waits to be asked.
	 * A browser shows its own downloads. */
	const follow = (answer: Promise<null> | null, id?: string) => {
		if (IS_WEB || !id || prompts.more) return answer
		return (
			answer?.then((done) => {
				setAccepted(id)
				return done
			}) ?? null
		)
	}
	const fail = (answer: Promise<null> | null) =>
		void answer?.catch((error) =>
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(error),
				type: 'error',
			})
		)

	const { offer, pair, conflict } = prompts
	const from = offer && contacts.find((c) => c.id === offer.from)
	// A "this is my device" ask only shows on Devices; say so on any other screen.
	const onDevices = location.pathname === '/devices'
	const announced = useRef(new Set<string>())
	useEffect(() => {
		for (const c of contacts) {
			const asking = c.myDeviceRequest === 'received' && !c.blocked
			if (!asking) announced.current.delete(c.id)
			else if (!announced.current.has(c.id)) {
				announced.current.add(c.id)
				if (!onDevices)
					toastManager.add({
						title: t('devices.askTitle', { name: c.name }),
						timeout: 15_000,
						actionProps: {
							children: t('devices.askReview'),
							onClick: () => navigate('/devices'),
						},
					})
			}
		}
	}, [contacts, onDevices, navigate, t])
	const [webFolder, setWebFolder] = useState<string>()
	const offerId = offer?.id
	// Read per offer: the folder can change on the Receive screen meanwhile.
	useEffect(() => {
		if (IS_WEB && offerId) void saveFolderName().then(setWebFolder)
	}, [offerId])
	const normalFolder =
		settings?.downloadDir.kind === 'path'
			? folderLabel(settings.downloadDir.path)
			: t('receiveScreen.downloads')
	useCoreEvents((event) => {
		if (event.kind === 'saveFolderMissing')
			toastManager.add({
				title: t('contacts.saveFolderMissing', { name: event.data.name }),
				description: t('contacts.saveFolderMissingHint', {
					folder: normalFolder,
				}),
				type: 'warning',
			})
	})
	// A folder picked for this receive, and whether it becomes the sender's.
	const [picked, setPicked] = useState<{
		offer: string
		path: string
		always: boolean
	}>()
	const chosen = picked && picked.offer === offerId ? picked : undefined
	// A Drop folder's files go where its own prompt says, not the sender's folder.
	const senderDir = offer?.dropFolder ? undefined : from?.saveDir
	const app = offer?.sender?.app
	const appDir = app?.kind === 'send' ? app.folder : undefined
	const savesTo = chosen
		? folderLabel(chosen.path)
		: (senderDir ?? appDir)
			? folderLabel(senderDir ?? appDir ?? '')
			: IS_WEB
				? (webFolder ?? t('receiveScreen.downloads'))
				: normalFolder

	// Conflicts block a running receive, so they come first.
	if (conflict)
		return (
			<ReceiveConflictSheet
				names={conflict.names}
				onResolve={(replace) => fail(prompts.resolveConflict(replace))}
			/>
		)
	if (pair)
		return (
			<PairRequestSheet
				request={{
					who: {
						// A code's device says no name until it's paired.
						name: pair.name || t('contacts.request.unnamed'),
						photo: pair.photo ?? undefined,
						seed: pair.deviceId,
					},
					code: pair.code ?? undefined,
					viaLink: pair.viaLink,
					outgoing: !pair.incoming,
				}}
				onRespond={(accept) => fail(prompts.respondToPair(accept))}
			/>
		)
	return (
		<IncomingRequestSheet
			request={
				offer
					? {
							sender: offerFace(offer, contacts, nearby),
							// An app's token proved it is the one that was allowed in.
							unverified: !from && !offer.sender?.app,
							title: itemsTitle(offer.items),
							totalSize: offer.items.reduce((sum, i) => sum + i.size, 0),
							savesTo,
							insteadOf: offer.insteadOf ?? undefined,
							dropFolder: offer.dropFolder ?? undefined,
							declined: offer.declined,
						}
					: null
			}
			// A Drop folder's files can go somewhere of their own (desktop);
			// a contact's files somewhere else this time, or from now on.
			onChooseFolder={
				offer?.dropFolder
					? IS_TAURI && !IS_MOBILE
						? async () => {
								const path = await client.pickFolder().catch(() => null)
								if (path) fail(follow(prompts.acceptOfferInto(path), offerId))
							}
						: undefined
					: from && offerId && IS_TAURI
						? async () => {
								const path = await client.pickFolder().catch(() => null)
								if (path) setPicked({ offer: offerId, path, always: false })
							}
						: undefined
			}
			alwaysSaveHere={
				chosen && from
					? {
							checked: chosen.always,
							onChange: (always) => setPicked({ ...chosen, always }),
						}
					: undefined
			}
			onRespond={(accept) => {
				if (accept && chosen) {
					if (chosen.always && from)
						fail(client.setContactSaveDir(from.id, chosen.path))
					fail(follow(prompts.acceptOfferInto(chosen.path), offerId))
					return
				}
				if (accept) void prepareSaveFolder()
				const answer = prompts.respondToOffer(accept)
				fail(accept ? follow(answer, offerId) : answer)
			}}
			more={prompts.more}
			onLater={prompts.putOff}
			onUndo={() => fail(prompts.undoDecline())}
		/>
	)
}
