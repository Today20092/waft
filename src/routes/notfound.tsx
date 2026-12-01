import { Link } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { useTranslation } from '@/i18n'

export function NotFoundPage() {
	const { t } = useTranslation()
	return (
		<ScreenShell title={t('notFound.title')} back>
			<p className="text-muted-foreground text-sm">{t('notFound.body')}</p>
			<Link
				to="/"
				className="text-primary text-sm underline underline-offset-4"
			>
				{t('notFound.home')}
			</Link>
		</ScreenShell>
	)
}
