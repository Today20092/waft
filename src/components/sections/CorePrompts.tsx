import { toastManager } from '@/components/ui/toast'
import { errorMessage, useContacts, usePrompts, useSettings } from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'
import { IS_WEB } from '@/lib/platform'
import { IncomingRequestSheet } from './IncomingRequestSheet'
import { PairRequestSheet } from './PairRequestSheet'
import { ReceiveConflictSheet } from './ReceiveConflictSheet'

/** The sheets for the core's questions, on every screen. One at a time. */
export function CorePrompts() {
	const { t } = useTranslation()
	const prompts = usePrompts()
	const contacts = useContacts().data ?? []
	const settings = useSettings().data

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
	const savesTo =
		!IS_WEB && settings?.downloadDir.kind === 'path'
			? settings.downloadDir.path
			: t('receiveScreen.downloads')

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
					who: { name: pair.name, photo: pair.photo ?? undefined },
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
							sender: from
								? toFace(from)
								: { name: t('history.row.unknownDevice') },
							fileCount: offer.items.length,
							totalSize: offer.items.reduce((sum, i) => sum + i.size, 0),
							savesTo,
						}
					: null
			}
			onRespond={(accept) => fail(prompts.respondToOffer(accept))}
		/>
	)
}
