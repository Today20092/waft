import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { usePermissions, useSettings } from '@/core'
import { useOpenAtLogin } from '@/hooks/useOpenAtLogin'
import { useTranslation } from '@/i18n'
import { markAnswered, OPEN_AT_LOGIN, SETUP, wasAnswered } from '@/lib/answered'
import { shouldOpen } from './SetupSheet'
import { StatusNotice } from './StatusNotice'

/**
 * Asks someone who set Waft up before setup had the switch whether to open it
 * at login (#569): once, and in the page, since they came to send something.
 */
export function OpenAtLoginCard() {
	const { t } = useTranslation()
	const { on, set } = useOpenAtLogin()
	const { permissions } = usePermissions()
	const deviceName = useSettings().data?.deviceName
	const [declined, setDeclined] = useState(false)

	// A new install answers in the setup sheet instead.
	const setupFirst =
		!permissions ||
		deviceName === undefined ||
		shouldOpen({ permissions, deviceName, dismissed: wasAnswered(SETUP) })
	if (on !== false || declined || setupFirst || wasAnswered(OPEN_AT_LOGIN))
		return null
	return (
		<StatusNotice tone="info" title={t('openAtLogin.askTitle')}>
			<div className="flex flex-col gap-2">
				{t('openAtLogin.why')}
				<div className="flex gap-2">
					<Button size="sm" onClick={() => set(true)}>
						{t('settingsScreen.openAtLogin')}
					</Button>
					<Button
						size="sm"
						variant="ghost"
						onClick={() => {
							markAnswered(OPEN_AT_LOGIN)
							setDeclined(true)
						}}
					>
						{t('setup.later')}
					</Button>
				</div>
			</div>
		</StatusNotice>
	)
}
