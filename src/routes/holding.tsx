import { Navigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { HoldingSettings } from '@/components/sections/HoldingSettings'
import { useHolding, useSettings } from '@/core'
import { useTranslation } from '@/i18n'

/** `/settings/holding`: the holder settings and what is held, on desktops. */
export function HoldingPage() {
	const { t } = useTranslation()
	const settings = useSettings().data
	const holding = useHolding()
	// Phones, tablets and the browser never hold: back to Settings.
	if (holding && !holding.available) return <Navigate to="/settings" replace />
	return (
		<ScreenShell title={t('holding.title')} wide back nav="settings">
			{settings && <HoldingSettings settings={settings} />}
		</ScreenShell>
	)
}
