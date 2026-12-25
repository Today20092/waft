import { useEffect, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'
import { buzz } from '@/lib/haptics'
import { formatInvite, inviteKind } from '@/lib/invite'
import { scanCamera } from '@/lib/scan'
import { StatusNotice } from './StatusNotice'

/**
 * The camera, pointed at the code on another device's Add a contact screen.
 * A pairing code closes the sheet; anything else says so and keeps looking.
 */
export function ScanSheet({
	open,
	onClose,
	onScan,
	onType,
	exclude,
}: {
	open: boolean
	onClose: () => void
	/** They would rather type the code. */
	onType: () => void
	/** A pairing link, ready to pair with. */
	onScan: (link: string) => void
	/** This device's own code and link. */
	exclude: string[]
}) {
	const { t } = useTranslation()
	return (
		<Drawer
			open={open}
			onOpenChange={(isOpen) => {
				if (!isOpen) onClose()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('contacts.scan.title')}</DrawerTitle>
					<DrawerDescription>
						{t('contacts.scan.description')}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel>
					{open && (
						<Camera onClose={onClose} onScan={onScan} exclude={exclude} />
					)}
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" variant="secondary" onClick={onType}>
						{t('contacts.scan.enterInstead')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

function Camera({
	onClose,
	onScan,
	exclude,
}: {
	onClose: () => void
	onScan: (link: string) => void
	exclude: string[]
}) {
	const { t } = useTranslation()
	const video = useRef<HTMLVideoElement>(null)
	const [problem, setProblem] = useState<'denied' | 'failed' | null>(null)
	const [wrong, setWrong] = useState<'own' | 'other' | null>(null)
	// The camera outlives renders; it reads the latest through this ref.
	const latest = useRef({ onClose, onScan, exclude })
	latest.current = { onClose, onScan, exclude }

	useEffect(() => {
		if (!video.current) return
		const camera = new AbortController()
		scanCamera(
			video.current,
			(text) => {
				if (camera.signal.aborted) return
				const link = formatInvite(text)
				if (inviteKind(link) !== 'link') setWrong('other')
				else if (latest.current.exclude.includes(link)) setWrong('own')
				else {
					camera.abort()
					buzz('success')
					latest.current.onScan(link)
				}
			},
			camera.signal
		).catch((error) => {
			if (camera.signal.aborted) return
			setProblem(error?.name === 'NotAllowedError' ? 'denied' : 'failed')
		})
		// Leaving Waft turns the camera off; the phone would freeze the picture anyway.
		const hidden = () => document.hidden && latest.current.onClose()
		document.addEventListener('visibilitychange', hidden)
		return () => {
			camera.abort()
			document.removeEventListener('visibilitychange', hidden)
		}
	}, [])

	if (problem)
		return (
			<StatusNotice tone="warning" title={t(`contacts.scan.${problem}`)}>
				{t(`contacts.scan.${problem}Help`)}
			</StatusNotice>
		)
	return (
		<div className="flex flex-col gap-3">
			<video
				ref={video}
				muted
				playsInline
				aria-label={t('contacts.scan.view')}
				className="mx-auto aspect-square w-full max-w-80 rounded-3xl bg-muted object-cover"
			/>
			<p
				role="status"
				className="min-h-10 text-center text-muted-foreground text-sm"
			>
				{wrong && t(`contacts.scan.${wrong}`)}
			</p>
		</div>
	)
}
