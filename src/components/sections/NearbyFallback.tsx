import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { IS_ANDROID } from '@/lib/platform'
import { OfflineNetworkSheet } from './OfflineNetworkSheet'
import { StatusNotice } from './StatusNotice'

type Action = { label: string; onClick: () => void }

/**
 * Nearby found no one, or can't run here: say why in plain words and offer a
 * way that doesn't need the local network. `blocked` switches from the
 * "no one found" checklist to "this network/device can't do Nearby";
 * `details` is the raw engine reason, kept for support.
 */
export function NearbyFallback({
	blocked,
	details,
	scanning,
	primary,
	secondary,
}: {
	blocked?: string
	details?: string | null
	/** Still looking in the background; anyone found replaces this view. */
	scanning?: boolean
	primary: Action
	secondary?: Action
}) {
	const { t } = useTranslation()
	const [offline, setOffline] = useState(false)
	const reasons = [
		t('contacts.add.nearbyReasonWifi'),
		t('contacts.add.nearbyReasonOpen'),
		t('contacts.add.nearbyReasonVisible'),
		t('contacts.add.nearbyReasonNetwork'),
	]
	return (
		<div className="flex flex-col gap-4">
			{blocked ? (
				<StatusNotice tone="warning" title={blocked}>
					<p>{t('contacts.add.nearbyFallbackBody')}</p>
					{details && (
						<details className="mt-1">
							<summary className="cursor-pointer">
								{t('contacts.add.nearbyDetails')}
							</summary>
							<code className="mt-1 block break-words font-mono text-xs">
								{details}
							</code>
						</details>
					)}
				</StatusNotice>
			) : (
				<section className="flex flex-col gap-2 text-sm">
					<h3 className="font-medium">{t('contacts.add.nearbyEmptyTitle')}</h3>
					{scanning && (
						<p className="text-muted-foreground" role="status">
							{t('contacts.add.nearbyStillLooking')}
						</p>
					)}
					<ul className="flex list-disc flex-col gap-1 ps-5 text-muted-foreground">
						{reasons.map((r) => (
							<li key={r}>{r}</li>
						))}
					</ul>
				</section>
			)}
			<div className="flex flex-col gap-2 *:rounded-full">
				<Button onClick={primary.onClick}>{primary.label}</Button>
				{secondary && (
					<Button variant="ghost" onClick={secondary.onClick}>
						{secondary.label}
					</Button>
				)}
				{/* No shared Wi-Fi at all: an Android phone can make one. */}
				{IS_ANDROID && (
					<Button variant="ghost" onClick={() => setOffline(true)}>
						{t('offline.open')}
					</Button>
				)}
			</div>
			{IS_ANDROID && (
				<OfflineNetworkSheet open={offline} onClose={() => setOffline(false)} />
			)}
		</div>
	)
}
