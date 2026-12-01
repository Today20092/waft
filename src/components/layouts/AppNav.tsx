import {
	ClockCounterClockwiseIcon,
	DownloadSimpleIcon,
	GearSixIcon,
	PaperPlaneTiltIcon,
	UsersThreeIcon,
} from '@phosphor-icons/react'
import { Link } from 'react-router-dom'
import lockupInk from '@/assets/brand/lockup-ink.svg'
import lockupWhite from '@/assets/brand/lockup-white.svg'
import { cn } from '@/lib/utils'

export type NavKey = 'send' | 'receive' | 'history' | 'contacts' | 'settings'

const paths: Record<NavKey, string> = {
	send: '/',
	receive: '/receive',
	history: '/history',
	contacts: '/contacts',
	settings: '/settings',
}

const items = [
	{ key: 'send', label: 'Send', Icon: PaperPlaneTiltIcon },
	{ key: 'receive', label: 'Receive', Icon: DownloadSimpleIcon },
	{ key: 'history', label: 'History', Icon: ClockCounterClockwiseIcon },
	{ key: 'contacts', label: 'Contacts', Icon: UsersThreeIcon },
	{ key: 'settings', label: 'Settings', Icon: GearSixIcon },
] as const

/** Sidebar on wide screens, bottom tab bar on narrow ones. */
export function AppNav({
	active,
	variant = 'sidebar',
	className,
}: {
	active: NavKey
	variant?: 'sidebar' | 'bar'
	className?: string
}) {
	const bar = variant === 'bar'
	return (
		<nav
			aria-label="Main"
			className={cn(
				bar
					? 'flex shrink-0 bg-background pb-1'
					: 'w-52 shrink-0 flex-col gap-1 bg-muted/40 p-3',
				className
			)}
		>
			{!bar && (
				<div className="px-2 pt-1 pb-4">
					<img src={lockupInk} alt="Waft" className="h-7 dark:hidden" />
					<img src={lockupWhite} alt="Waft" className="hidden h-7 dark:block" />
				</div>
			)}
			{items.map(({ key, label, Icon }) => (
				// Links, so the browser's open-in-new-tab and history work.
				<Link
					key={key}
					to={paths[key]}
					aria-current={key === active ? 'page' : undefined}
					className={cn(
						'flex items-center text-muted-foreground aria-[current=page]:text-foreground',
						bar
							? 'flex-1 flex-col gap-0.5 py-2 text-[11px]'
							: 'gap-2 rounded-lg px-2 py-1.5 text-sm aria-[current=page]:bg-muted aria-[current=page]:font-medium'
					)}
				>
					<Icon
						aria-hidden
						className="size-5"
						weight={key === active ? 'fill' : 'regular'}
					/>
					{label}
				</Link>
			))}
		</nav>
	)
}
