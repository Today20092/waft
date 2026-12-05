import {
	ClockCounterClockwiseIcon,
	DownloadSimpleIcon,
	GearSixIcon,
	PaperPlaneTiltIcon,
	UsersThreeIcon,
} from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { Link } from 'react-router-dom'
import lockupInk from '@/assets/brand/lockup-ink.svg'
import lockupWhite from '@/assets/brand/lockup-white.svg'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'

export type NavKey = 'send' | 'receive' | 'contacts' | 'history' | 'settings'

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
	{ key: 'contacts', label: 'People', Icon: UsersThreeIcon },
	{ key: 'history', label: 'History', Icon: ClockCounterClockwiseIcon },
	{ key: 'settings', label: 'Settings', Icon: GearSixIcon },
] as const

/**
 * Sidebar on wide screens, bottom tab bar on narrow ones. Four fixed tabs
 * (ADR 0014); on narrow screens Settings is the header's gear instead.
 */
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
			{items
				.filter(({ key }) => !(bar && key === 'settings'))
				.map(({ key, label, Icon }) => (
					// Links, so the browser's open-in-new-tab and history work.
					<Link
						key={key}
						to={paths[key]}
						aria-current={key === active ? 'page' : undefined}
						className={cn(
							'relative isolate flex items-center text-muted-foreground transition-colors aria-[current=page]:text-foreground',
							bar
								? 'flex-1 flex-col gap-0.5 py-1 text-[11px]'
								: 'gap-2 rounded-lg px-2 py-1.5 text-sm aria-[current=page]:font-medium',
							!bar && key === 'settings' && 'mt-auto'
						)}
					>
						{/* Each screen mounts its own nav; the shared layoutId lets the pill glide from the old tab to the new one. */}
						{key === active && (
							<motion.span
								aria-hidden
								layoutId={bar ? 'nav-pill-bar' : 'nav-pill'}
								className={cn(
									'absolute -z-10 bg-muted',
									bar
										? 'inset-x-0 top-1 mx-auto h-7 w-14 rounded-full'
										: 'inset-0 rounded-lg'
								)}
							/>
						)}
						<motion.span
							key={key === active ? 'on' : 'off'}
							initial={key === active ? { scale: 0.7 } : false}
							animate={{ scale: 1 }}
							transition={spring.bouncy}
							className={cn('grid', bar && 'h-7 place-items-center')}
						>
							<Icon
								aria-hidden
								className="size-5"
								weight={key === active ? 'fill' : 'regular'}
							/>
						</motion.span>
						{label}
					</Link>
				))}
		</nav>
	)
}
