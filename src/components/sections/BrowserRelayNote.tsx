import { useState } from 'react'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { IS_WEB } from '@/lib/platform'

const SEEN_KEY = 'waft.browserRelayNoteSeen'

function seen() {
	try {
		return localStorage.getItem(SEEN_KEY) === '1'
	} catch {
		return false
	}
}

/** In the browser, says once that transfers go through a relay; hidden after "Got it". */
export function BrowserRelayNote() {
	const { t } = useTranslation()
	const [hidden, setHidden] = useState(seen)
	if (!IS_WEB || hidden) return null
	const dismiss = () => {
		try {
			localStorage.setItem(SEEN_KEY, '1')
		} catch {
			// Private windows may refuse; it shows again next time.
		}
		setHidden(true)
	}
	return (
		<StatusNotice
			tone="info"
			title={t('browserRelay.title')}
			action={
				<Button size="sm" variant="outline" onClick={dismiss}>
					{t('browserRelay.dismiss')}
				</Button>
			}
		>
			{t('browserRelay.body')}
		</StatusNotice>
	)
}
