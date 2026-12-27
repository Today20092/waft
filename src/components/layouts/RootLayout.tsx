import { MotionConfig } from 'motion/react'
import {
	type ReactNode,
	useEffect,
	useLayoutEffect,
	useMemo,
	useState,
} from 'react'
import { Outlet, useMatch } from 'react-router-dom'
import { NavCounts } from '@/components/layouts/AppNav'
import { BrowserKeyNotice } from '@/components/sections/BrowserKeyNotice'
import { CoreFailed, CoreLoading } from '@/components/sections/CoreBoot'
import { CorePrompts } from '@/components/sections/CorePrompts'
import { CrashPrompt } from '@/components/sections/CrashPrompt'
import { DropFolderNotices } from '@/components/sections/DropFolderNotices'
import { EventSounds } from '@/components/sections/EventSounds'
import { ExternalLinks } from '@/components/sections/ExternalLinks'
import { FeedbackProvider } from '@/components/sections/FeedbackSheet'
import { warnSavingToDownloads } from '@/components/sections/prepareSaveFolder'
import { SetupSheet } from '@/components/sections/SetupSheet'
import { UpdateNotice } from '@/components/sections/UpdateNotice'
import { UsageConsent } from '@/components/sections/UsageCount'
import { WhatsNewProvider } from '@/components/sections/WhatsNewSheet'
import { SenderProvider } from '@/components/sender/SenderProvider'
import { ToastProvider } from '@/components/ui/toast'
import { CoreProvider, TransfersProvider, useSettings } from '@/core'
import { useHistoryActivity } from '@/hooks/useActivity'
import { applyAppearance, DeviceHue, useDeviceHue } from '@/lib/accent'
import { spring } from '@/lib/motion'
import { IS_ANDROID } from '@/lib/platform'

/** Each window follows the saved brightness and palette, including the Mac panel. */
export function ThemeSync({ children }: { children?: ReactNode }) {
	const settings = useSettings().data
	const inSettings = useMatch('/settings') !== null
	const hue = useDeviceHue(inSettings || !!settings?.deviceColors)
	const theme = settings?.theme
	const accent = settings?.accent
	const device = settings?.deviceColors
	useLayoutEffect(() => {
		if (theme && accent) applyAppearance(theme, accent, !!device, hue)
	}, [theme, accent, device, hue])
	return <DeviceHue.Provider value={hue}>{children}</DeviceHue.Provider>
}

/** Android shrinks the page for the keyboard just after a field takes focus,
 * so the field can end up under it: scroll it back into view. */
function KeepFocusInView() {
	useEffect(() => {
		if (!IS_ANDROID) return
		const onResize = () => {
			const field = document.activeElement
			if (
				field instanceof HTMLInputElement ||
				field instanceof HTMLTextAreaElement
			)
				field.scrollIntoView({ block: 'nearest' })
		}
		window.addEventListener('resize', onResize)
		return () => window.removeEventListener('resize', onResize)
	}, [])
	return null
}

/** Every screen: the core client, live transfers, the app-wide sender, toasts, feedback. */
/** The tabs' counts, read once for every screen's nav. */
function NavActivity({ children }: { children: ReactNode }) {
	const { history, attention } = useHistoryActivity()
	// Progress events come often; the nav only renders when a count changes.
	const counts = useMemo(() => ({ history, attention }), [history, attention])
	return <NavCounts.Provider value={counts}>{children}</NavCounts.Provider>
}

export function RootLayout() {
	// First-launch sheets come one after another: setup, then a crash report, then usage consent.
	const [setupShowing, setSetupShowing] = useState(false)
	return (
		<CoreProvider
			onFolderUnavailable={warnSavingToDownloads}
			loading={<CoreLoading />}
			failed={(error) => <CoreFailed error={error} />}
		>
			<TransfersProvider>
				<SenderProvider>
					{/* Top, not bottom: the bottom holds each screen's main buttons and the tab bar, and a toast there covered them. */}
					<ToastProvider position="top-center">
						<EventSounds />
						<BrowserKeyNotice />
						<KeepFocusInView />
						{/* One default spring for every motion component; reduced motion keeps fades, drops movement. */}
						<MotionConfig transition={spring.snappy} reducedMotion="user">
							<FeedbackProvider>
								<WhatsNewProvider>
									<CorePrompts />
									<DropFolderNotices />
									{!setupShowing && <CrashPrompt />}
									{!setupShowing && <UsageConsent />}
									<UpdateNotice />
									<SetupSheet onShowingChange={setSetupShowing} />
									<div className="h-dvh pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)]">
										<NavActivity>
											<ExternalLinks>
												<ThemeSync>
													<Outlet />
												</ThemeSync>
											</ExternalLinks>
										</NavActivity>
									</div>
								</WhatsNewProvider>
							</FeedbackProvider>
						</MotionConfig>
					</ToastProvider>
				</SenderProvider>
			</TransfersProvider>
		</CoreProvider>
	)
}
