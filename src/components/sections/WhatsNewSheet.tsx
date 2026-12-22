import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useEffect,
	useState,
} from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'
import { fetchReleaseNotes, type ReleaseNotes } from '@/lib/release-notes'
import { version } from '../../../package.json'
import { WhatsNewList } from './WhatsNewList'

const WHATS_NEW = 'https://usewaft.app/whats-new'

const WhatsNewContext = createContext<() => void>(() => {})

/** Opens the What's new sheet: from the "Updated" toast and Settings → About. */
export const useWhatsNew = () => useContext(WhatsNewContext)

/** Mounts the one What's new sheet and lets any screen open it. */
export function WhatsNewProvider({ children }: { children: ReactNode }) {
	const { t } = useTranslation()
	const [open, setOpen] = useState(false)
	// A new key per opening fetches again; the notes stay drawn while the sheet closes.
	const [opening, setOpening] = useState(0)
	const show = useCallback(() => {
		setOpen(true)
		setOpening((n) => n + 1)
	}, [])
	return (
		<WhatsNewContext.Provider value={show}>
			{children}
			<Drawer open={open} onOpenChange={setOpen}>
				<DrawerPopup showBar>
					<DrawerHeader>
						<DrawerTitle>{t('settingsScreen.whatsNew')}</DrawerTitle>
					</DrawerHeader>
					{/* Fetched on each opening: the notes are written after the build ships. */}
					{opening > 0 && <Notes key={opening} />}
					<DrawerFooter className="*:rounded-full">
						<Button size="lg" onClick={() => setOpen(false)}>
							{t('whatsNew.done')}
						</Button>
					</DrawerFooter>
				</DrawerPopup>
			</Drawer>
		</WhatsNewContext.Provider>
	)
}

type Load = 'loading' | 'failed' | ReleaseNotes[]

function Notes() {
	const { t } = useTranslation()
	const [load, setLoad] = useState<Load>('loading')
	const [attempt, setAttempt] = useState(0)
	// biome-ignore lint/correctness/useExhaustiveDependencies: attempt re-runs the fetch on Try again.
	useEffect(() => {
		let live = true
		setLoad('loading')
		fetchReleaseNotes(version).then(
			(releases) => live && setLoad(releases),
			() => live && setLoad('failed')
		)
		return () => {
			live = false
		}
	}, [attempt])

	const webLink = (
		<a
			href={WHATS_NEW}
			target="_blank"
			rel="noopener noreferrer"
			className="self-start text-muted-foreground text-sm underline decoration-muted-foreground/40 underline-offset-4 hover:text-foreground"
		>
			{load === 'failed' ? t('whatsNew.openOnWeb') : t('whatsNew.allReleases')}
		</a>
	)

	return (
		// Tall from the start, so the sheet doesn't leap up when the notes arrive.
		<DrawerPanel className="min-h-[50dvh]">
			{load === 'loading' ? (
				<div
					role="status"
					aria-label={t('whatsNew.loading')}
					className="flex flex-col gap-3"
				>
					<div className="h-5 w-32 animate-pulse rounded bg-muted" />
					<div className="h-4 w-full animate-pulse rounded bg-muted" />
					<div className="h-4 w-5/6 animate-pulse rounded bg-muted" />
					<div className="h-4 w-4/6 animate-pulse rounded bg-muted" />
				</div>
			) : load === 'failed' ? (
				<div className="flex flex-col gap-3">
					<p role="alert" className="text-sm">
						{t('whatsNew.couldNotLoad')}
					</p>
					<div className="flex flex-wrap items-center gap-4">
						<Button
							size="sm"
							variant="outline"
							className="rounded-full"
							onClick={() => setAttempt((n) => n + 1)}
						>
							{t('whatsNew.tryAgain')}
						</Button>
						{webLink}
					</div>
				</div>
			) : (
				<div className="flex flex-col gap-6">
					{load.length === 0 ? (
						<p className="text-sm">{t('whatsNew.none')}</p>
					) : (
						<WhatsNewList releases={load} current={version} />
					)}
					{webLink}
				</div>
			)}
		</DrawerPanel>
	)
}
