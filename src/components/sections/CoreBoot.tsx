import { ArrowClockwiseIcon } from '@phosphor-icons/react'
import { useEffect, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'
import { useTranslation } from '@/i18n'

/** While the core starts: in a browser it downloads first, which can take a moment. */
export function CoreLoading({ delayMs = 200 }: { delayMs?: number }) {
	const { t } = useTranslation()
	// The apps start in a blink: a spinner that flashes for a frame looks broken.
	const [shown, setShown] = useState(delayMs <= 0)
	useEffect(() => {
		if (shown) return
		const timer = setTimeout(() => setShown(true), delayMs)
		return () => clearTimeout(timer)
	}, [delayMs, shown])
	return (
		<main
			aria-busy="true"
			className="grid min-h-dvh place-items-center bg-background p-6 text-center text-foreground"
		>
			{shown && (
				<p
					role="status"
					className="flex items-center gap-2 text-muted-foreground text-sm"
				>
					<Spinner aria-hidden />
					{t('boot.loading')}
				</p>
			)}
		</main>
	)
}

/** The core couldn't start: say so plainly and offer a reload, which starts it again. */
export function CoreFailed({
	error,
	reload = () => window.location.reload(),
}: {
	error: string
	reload?: () => void
}) {
	const { t } = useTranslation()
	return (
		<main className="grid min-h-dvh place-items-center bg-background p-6 text-foreground">
			<div
				role="alert"
				className="flex max-w-sm flex-col items-center gap-3 text-center"
			>
				<h1 className="font-semibold text-lg">{t('boot.failedTitle')}</h1>
				<p className="text-muted-foreground text-sm">{t('boot.failedBody')}</p>
				<p className="text-muted-foreground text-xs">{error}</p>
				<Button size="lg" className="mt-2 rounded-full" onClick={reload}>
					<ArrowClockwiseIcon aria-hidden />
					{t('boot.retry')}
				</Button>
			</div>
		</main>
	)
}
