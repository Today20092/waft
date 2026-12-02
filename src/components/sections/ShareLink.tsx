import { CopyIcon } from '@phosphor-icons/react'
import QRCode from 'react-qr-code'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import { useTranslation } from '@/i18n'
import { copyText } from '@/lib/format'

function copyWithToast(text: string) {
	void copyText(text).then(
		() => toastManager.add({ title: 'Copied', type: 'success' }),
		() => toastManager.add({ title: "Couldn't copy", type: 'error' })
	)
}

/** A Wormhole code, large enough to read out or type from across a desk. */
export function ShareCode({ code, note }: { code: string; note?: string }) {
	return (
		<section className="flex flex-col items-center gap-4 rounded-3xl bg-muted/60 p-5">
			<p className="select-all break-all text-center font-medium font-mono text-2xl">
				{code}
			</p>
			<Button size="sm" variant="outline" onClick={() => copyWithToast(code)}>
				<CopyIcon />
				Copy
			</Button>
			{note && (
				<p className="text-center text-muted-foreground text-xs">{note}</p>
			)}
		</section>
	)
}

/** A link + QR for someone who isn't paired. Copy copies `url` unless `onCopy` is given. */
export function ShareLink({
	url,
	note,
	expiresAtMs,
	onCopy,
}: {
	url: string
	note?: string
	/** When the link stops working; shown under the link. */
	expiresAtMs?: number
	onCopy?: () => void
}) {
	const { t } = useTranslation()
	const copy = onCopy ?? (() => copyWithToast(url))
	return (
		<section className="flex flex-col items-center gap-4 rounded-3xl bg-muted/60 p-5">
			<div className="rounded-lg bg-white p-3">
				<QRCode value={url} size={148} />
			</div>
			<div className="flex w-full items-center gap-2 rounded-full bg-background py-1 pr-1 pl-4">
				<span className="min-w-0 flex-1 truncate font-mono text-xs">{url}</span>
				<Button size="sm" variant="outline" onClick={copy}>
					<CopyIcon />
					Copy
				</Button>
			</div>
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
