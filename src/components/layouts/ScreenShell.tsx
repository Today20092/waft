import { CaretLeftIcon, GearSixIcon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import type { ReactNode } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import {
	ActivityLink,
	AppNav,
	type NavKey,
	paths,
} from '@/components/layouts/AppNav'
import { Button } from '@/components/ui/button'
import { spring } from '@/lib/motion'

interface ScreenShellProps {
	title: string
	/** Sub-screens show a back button and hide the tab bar. */
	back?: boolean | (() => void)
	nav?: NavKey
	/** A small action at the header's end, e.g. People's map. */
	headerAction?: ReactNode
	wide?: boolean
	/** The screen's one primary action (plus at most one secondary), pinned to the bottom. */
	action?: ReactNode
	children: ReactNode
}

/** Screen shell: header · body · primary action. Adapts to its own width (@container), not the window. */
export function ScreenShell({
	title,
	back,
	nav = 'send',
	headerAction,
	wide,
	action,
	children,
}: ScreenShellProps) {
	const navigate = useNavigate()
	// The first screen opened (a bookmark) has nothing to go back to: its tab instead.
	const first = useLocation().key === 'default'
	const goBack = () =>
		first ? navigate(paths[nav], { replace: true }) : navigate(-1)
	return (
		<div className="@container flex h-full bg-background text-foreground">
			<AppNav active={nav} className="hidden @3xl:flex" />
			<div className="flex min-w-0 flex-1 flex-col">
				<header className="flex h-14 shrink-0 items-center gap-1 px-3 @3xl:px-8">
					{back && (
						<Button
							variant="ghost"
							size="icon"
							aria-label="Back"
							onClick={() => (typeof back === 'function' ? back() : goBack())}
						>
							<CaretLeftIcon />
						</Button>
					)}
					{/* Keyed by title: "Sending" turning into "Sent" fades in instead of swapping. */}
					<motion.h1
						key={title}
						initial={{ opacity: 0, y: 4 }}
						animate={{ opacity: 1, y: 0 }}
						className="truncate px-1 font-extrabold text-2xl tracking-tight"
					>
						{title}
					</motion.h1>
					<div className="ms-auto flex items-center gap-1">
						{headerAction}
						{back && <ActivityLink className="@3xl:hidden" />}
						{/* Narrow screens have no Settings tab (ADR 0014); the sidebar has one. */}
						{!back && nav !== 'settings' && (
							<Button
								variant="ghost"
								size="icon"
								aria-label="Settings"
								className="@3xl:hidden"
								onClick={() => navigate('/settings')}
							>
								<GearSixIcon />
							</Button>
						)}
					</div>
				</header>
				<main className="flex-1 overflow-y-auto px-4 py-5 @3xl:px-8 @3xl:py-8">
					{/* Each screen settles in from just below; the nav stays put, so you keep your bearings. */}
					<motion.div
						initial={{ opacity: 0, y: 10 }}
						animate={{ opacity: 1, y: 0 }}
						transition={spring.smooth}
						className={
							wide
								? 'mx-auto flex max-w-5xl flex-col gap-4'
								: nav === 'settings' && !back
									? 'mx-auto flex max-w-3xl flex-col gap-4'
									: 'mx-auto flex max-w-xl flex-col gap-4'
						}
					>
						{children}
					</motion.div>
				</main>
				{action && (
					<footer className="shrink-0 px-4 pt-2 pb-4 @3xl:px-8">
						<motion.div
							initial={{ opacity: 0, y: 16 }}
							animate={{ opacity: 1, y: 0 }}
							className="mx-auto flex max-w-xl gap-2 *:flex-1 *:rounded-full"
						>
							{action}
						</motion.div>
					</footer>
				)}
				{!back && <AppNav active={nav} variant="bar" className="@3xl:hidden" />}
			</div>
		</div>
	)
}
