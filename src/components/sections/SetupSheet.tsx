import {
	BellIcon,
	CheckIcon,
	PowerIcon,
	WifiHighIcon,
} from '@phosphor-icons/react'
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
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { toastManager } from '@/components/ui/toast'
import type { Access, Permission, Permissions } from '@/core'
import {
	errorMessage,
	useClient,
	useMyDevice,
	usePermissions,
	useSettings,
} from '@/core'
import { useOpenAtLogin } from '@/hooks/useOpenAtLogin'
import { useTranslation } from '@/i18n'
import { markAnswered, wasAnswered } from '@/lib/answered'
import { IS_TAURI } from '@/lib/platform'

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

/**
 * Whether the first-run sheet opens: once, in the app, while a permission has
 * never been asked or the device still has the system's name (a desktop's is
 * its host name, like DESKTOP-7Q2K1, which is what contacts would see).
 */
export const shouldOpen = ({
	permissions,
	deviceName,
	dismissed,
}: {
	permissions?: Permissions
	/** The saved name: empty while the system's default is used. */
	deviceName?: string
	dismissed: boolean
}) =>
	!dismissed &&
	!!permissions &&
	deviceName !== undefined &&
	(deviceName === '' || present(permissions).some((p) => p.access === 'ask'))

/**
 * First run in the app: the name others see, and the permissions Waft wants,
 * explained before the system asks for any, and on a computer whether to open
 * at login. Shows once; Me and Settings keep them for later.
 */
export function SetupSheet({
	onShowingChange,
}: {
	/** Lets other first-launch sheets wait until this one closes. */
	onShowingChange?: (showing: boolean) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const { permissions, ask } = usePermissions()
	const settings = useSettings().data
	const deviceName = settings?.deviceName
	const myName = useMyDevice()?.name ?? ''
	const [open, setOpen] = useState(false)
	// Unset until typed in, so the field follows the name as it loads.
	const [name, setName] = useState<string>()
	const login = useOpenAtLogin()
	// Starts on, whatever the system says now; only finishing applies it.
	const [openAtLogin, setOpenAtLogin] = useState(true)

	const opens =
		IS_TAURI &&
		shouldOpen({
			permissions,
			deviceName,
			dismissed: wasAnswered('askedSetup', settings),
		})
	// Latched: answering the last dialog or saving the name doesn't snap the sheet shut.
	useEffect(() => {
		if (opens) setOpen(true)
	}, [opens])

	useEffect(() => onShowingChange?.(open), [open, onShowingChange])

	const renamed = name?.trim()
	const nameChanged = !!renamed && renamed !== myName

	const close = () => {
		setOpen(false)
		if (nameChanged)
			client.patchSettings({ deviceName: renamed }).catch((error) =>
				toastManager.add({
					title: t('contacts.failed'),
					description: errorMessage(error),
					type: 'error',
				})
			)
		// The sheet asked about login too, so the card for earlier installs never does.
		markAnswered(client, 'askedSetup', 'askedOpenAtLogin')
	}
	const finish = () => {
		if (login.on !== null && login.on !== openAtLogin) login.set(openAtLogin)
		close()
	}
	const done =
		!needsAttention(permissions) ||
		nameChanged ||
		(login.on !== null && openAtLogin)
	const asks = !!permissions && present(permissions).length > 0

	return (
		<Drawer open={open} onOpenChange={(next) => !next && close()}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('setup.title')}</DrawerTitle>
					<DrawerDescription>
						{t(asks ? 'setup.description' : 'setup.descriptionName')}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					<form
						onSubmit={(e) => {
							e.preventDefault()
							finish()
						}}
					>
						<label
							htmlFor="setup-name"
							className="mb-1.5 block px-1 font-medium text-sm"
						>
							{t('setup.nameLabel')}
						</label>
						<Input
							id="setup-name"
							aria-describedby="setup-name-hint"
							className="rounded-full"
							value={name ?? myName}
							maxLength={64}
							autoComplete="off"
							onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
								setName(e.target.value)
							}
						/>
						<p
							id="setup-name-hint"
							className="mt-1.5 px-1 text-muted-foreground text-xs"
						>
							{t('setup.nameHint')}
						</p>
					</form>
					{permissions && asks && (
						<div>
							<PermissionList permissions={permissions} onAsk={ask} />
							<p className="mt-2 px-1 text-muted-foreground text-xs">
								{t('setup.permissionsNote')}
							</p>
						</div>
					)}
					{login.on !== null && (
						<label
							htmlFor="setup-open-at-login"
							className="flex cursor-pointer items-center gap-3 rounded-3xl bg-muted/60 px-4 py-3.5"
						>
							<PowerIcon
								aria-hidden
								className="size-6 shrink-0 text-muted-foreground"
							/>
							<span className="min-w-0 flex-1">
								<span className="block font-medium text-sm">
									{t('settingsScreen.openAtLogin')}
								</span>
								<span className="block text-muted-foreground text-xs">
									{t('openAtLogin.why')}
								</span>
							</span>
							<Switch
								id="setup-open-at-login"
								checked={openAtLogin}
								onCheckedChange={setOpenAtLogin}
							/>
						</label>
					)}
					{permissions?.pushWake && (
						<p className="px-1 text-muted-foreground text-xs">
							{t('setup.wakeByPush')}
						</p>
					)}
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						variant={done ? 'default' : 'secondary'}
						onClick={finish}
					>
						{t(done ? 'setup.done' : 'setup.later')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
