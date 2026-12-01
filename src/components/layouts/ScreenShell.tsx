import { CaretLeftIcon } from '@phosphor-icons/react'
import type { ReactNode } from 'react'
import { useNavigate } from 'react-router-dom'
import { AppNav, type NavKey } from '@/components/layouts/AppNav'
import { Button } from '@/components/ui/button'

interface ScreenShellProps {
	title: string
	/** Sub-screens show a back button and hide the tab bar. */
	back?: boolean | (() => void)
	nav?: NavKey
	/** The screen's one primary action (plus at most one secondary), pinned to the bottom. */
	action?: ReactNode
	children: ReactNode
}

/** Screen shell: header · body · primary action. Adapts to its own width (@container), not the window. */
export function ScreenShell({
	title,
	back,
	nav = 'send',
	action,
	children,
}: ScreenShellProps) {
	const navigate = useNavigate()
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
							onClick={() =>
								typeof back === 'function' ? back() : navigate(-1)
							}
						>
							<CaretLeftIcon />
						</Button>
					)}
					<h1 className="truncate px-1 font-semibold text-base @3xl:text-lg">
						{title}
					</h1>
				</header>
				<main className="flex-1 overflow-y-auto px-4 py-5 @3xl:px-8 @3xl:py-8">
					<div className="mx-auto flex max-w-xl flex-col gap-4">{children}</div>
				</main>
				{action && (
					<footer className="shrink-0 px-4 pt-2 pb-4 @3xl:px-8">
						<div className="mx-auto flex max-w-xl gap-2 *:flex-1 *:rounded-full">
							{action}
						</div>
					</footer>
				)}
				{!back && <AppNav active={nav} variant="bar" className="@3xl:hidden" />}
			</div>
		</div>
	)
}
