import { Navigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AppAccessSettings } from '@/components/sections/AppAccess'
import { useTranslation } from '@/i18n'
import { IS_WEB } from '@/lib/platform'

/** `/settings/apps`: what programs that aren't Waft may do here (ADR 0019). */
export function AppsPage() {
	const { t } = useTranslation()
	// A browser tab can't be reached once it closes, so it allows nobody in.
	if (IS_WEB) return <Navigate to="/settings" replace />
	return (
		<ScreenShell title={t('appAccess.title')} back nav="settings">
			<AppAccessSettings />
		</ScreenShell>
	)
}
