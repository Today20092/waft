import { BellIcon, CheckIcon, WifiHighIcon } from '@phosphor-icons/react'
import { useEffect, useState } from 'react'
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
import type { Access, Permission, Permissions } from '@/core'
import { usePermissions } from '@/core'
import { useTranslation } from '@/i18n'
import { IS_ANDROID, IS_TAURI } from '@/lib/platform'

const ROWS = [
	{ key: 'notifications', Icon: BellIcon },
	{ key: 'localNetwork', Icon: WifiHighIcon },
] as const

/** Each permission this system has, with its state. */
const present = (permissions: Permissions) =>
	ROWS.flatMap((row) => {
		const access = permissions[row.key]
		return access ? [{ ...row, access }] : []
	})

/** Whether something here still needs the user. */
export const needsAttention = (permissions?: Permissions) =>
	!!permissions && present(permissions).some((p) => p.access !== 'granted')

/**
 * Notifications and the local network, each with why Waft wants it and the
 * one button that turns it on: the system dialog while it can still show,
 * else the system's settings page.
 */
export function PermissionList({
	permissions,
	onAsk,
}: {
	permissions: Permissions
	onAsk: (permission: Permission) => void
}) {
	const { t } = useTranslation()
	return (
		<ul className="divide-y divide-border/60 rounded-3xl bg-muted/60">
			{present(permissions).map(({ key, Icon, access }) => (
				<li key={key} className="flex items-center gap-3 px-4 py-3.5">
					<Icon aria-hidden className="size-6 shrink-0 text-muted-foreground" />
					<span className="min-w-0 flex-1">
						<span className="block font-medium text-sm">
							{t(`permissions.${key}`)}
						</span>
						<span className="block text-muted-foreground text-xs">
							{t(`permissions.${key}Why`)}
						</span>
					</span>
					<AccessAction access={access} onAsk={() => onAsk(key)} />
				</li>
			))}
		</ul>
	)
}

function AccessAction({
	access,
	onAsk,
}: {
	access: Access
	onAsk: () => void
}) {
	const { t } = useTranslation()
	if (access === 'granted')
		return (
			<span className="flex shrink-0 items-center gap-1 text-sm text-success-foreground">
				<CheckIcon aria-hidden className="size-4" />
				{t('permissions.allowed')}
			</span>
		)
	return (
		<Button
			size="sm"
			className="shrink-0 rounded-full"
			variant={access === 'ask' ? 'default' : 'outline'}
			onClick={onAsk}
		>
			{t(access === 'ask' ? 'permissions.allow' : 'permissions.openSettings')}
		</Button>
	)
}

const DISMISSED_KEY = 'waft.setupDismissed'

function wasDismissed() {
	try {
		return localStorage.getItem(DISMISSED_KEY) === '1'
	} catch {
		return false
	}
}

/**
 * First run in the app: explains the permissions Waft wants before the system
 * asks for any. Shows once, while one has never been asked; Settings keeps the
 * same list for later.
 */
export function SetupSheet({
	onShowingChange,
}: {
	/** Lets other first-launch sheets wait until this one closes. */
	onShowingChange?: (showing: boolean) => void
}) {
	const { t } = useTranslation()
	const { permissions, ask } = usePermissions()
	const [open, setOpen] = useState(false)

	const neverAsked =
		!!permissions && present(permissions).some((p) => p.access === 'ask')
	// Latched: answering the last dialog doesn't snap the sheet shut.
	useEffect(() => {
		if (IS_TAURI && neverAsked && !wasDismissed()) setOpen(true)
	}, [neverAsked])

	useEffect(() => onShowingChange?.(open), [open, onShowingChange])

	const close = () => {
		setOpen(false)
		try {
			localStorage.setItem(DISMISSED_KEY, '1')
		} catch {
			// Shows again next launch; nothing is lost.
		}
	}
	const done = !needsAttention(permissions)

	return (
		<Drawer open={open} onOpenChange={(next) => !next && close()}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('setup.title')}</DrawerTitle>
					<DrawerDescription>{t('setup.description')}</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel>
					{permissions && (
						<PermissionList permissions={permissions} onAsk={ask} />
					)}
					{IS_ANDROID && (
						<p className="mt-3 px-1 text-muted-foreground text-xs">
							{t('setup.wakeByPush')}
						</p>
					)}
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						variant={done ? 'default' : 'secondary'}
						onClick={close}
					>
						{t(done ? 'setup.done' : 'setup.later')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
