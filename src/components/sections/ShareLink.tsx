import { ShareNetworkIcon } from '@phosphor-icons/react'
import QRCode from 'react-qr-code'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { CopyButton } from './CopyButton'

/** A Wormhole code, large enough to read out or type from across a desk. */
export function ShareCode({ code, note }: { code: string; note?: string }) {
	return (
		<section className="flex flex-col items-center gap-4 rounded-3xl bg-muted/60 p-5">
			<p className="select-all break-all text-center font-medium font-mono text-2xl">
				{code}
			</p>
			<CopyButton text={code} />
			{note && (
				<p className="text-center text-muted-foreground text-xs">{note}</p>
			)}
		</section>
	)
}

/** A link + QR for someone who isn't paired. */
export function ShareLink({
	url,
	note,
	expiresAtMs,
	onShare,
}: {
	url: string
	note?: string
	/** When the link stops working; shown under the link. */
	expiresAtMs?: number
	/** Opens the share sheet (`useShare`); no Share button without it. */
	onShare?: () => Promise<unknown>
}) {
	const { t } = useTranslation()
	return (
		<section className="flex flex-col items-center gap-4 rounded-3xl bg-muted/60 p-5">
			<div className="rounded-lg bg-white p-3">
				<QRCode value={url} size={148} />
			</div>
			<div className="flex w-full items-center gap-2 rounded-full bg-background py-1 pr-1 pl-4">
				<span className="min-w-0 flex-1 truncate font-mono text-xs">{url}</span>
				<CopyButton text={url} />
			</div>
			{onShare && (
				<Button
					size="lg"
					className="w-full rounded-full"
					// A closed share sheet rejects; nothing to tell anyone.
					onClick={() => void onShare().catch(() => {})}
				>
					<ShareNetworkIcon aria-hidden />
					{t('shareLink.share')}
				</Button>
			)}
			{expiresAtMs != null && (
				<p className="text-center text-muted-foreground text-xs">
					{t('shareLink.expires', {
						time: new Date(expiresAtMs).toLocaleString(undefined, {
							dateStyle: 'medium',
							timeStyle: 'short',
						}),
					})}
				</p>
			)}
			{note && (
				<p className="text-center text-muted-foreground text-xs">{note}</p>
			)}
		</section>
	)
}
