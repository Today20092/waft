import { ArrowSquareOutIcon, DownloadSimpleIcon } from '@phosphor-icons/react'
import { useId } from 'react'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { useTranslation } from '@/i18n'
import { appLink, DOWNLOAD_URL, type Os, VISITOR_OS } from '@/lib/get-app'
import { IS_WEB } from '@/lib/platform'

/**
 * What a browser link page says around its transfer (#481): why it is slower
 * than the app, to keep the tab open while it runs, and how to get the app or
 * open the link in it. Stays on the page before, during and after: unlike
 * `BrowserRelayNote`, someone opening a link has never seen it before.
 */
export function BrowserLinkNotes({
	direction,
	link,
	active = false,
	os = VISITOR_OS,
}: {
	/** Downloading a share link, or uploading to a request link. */
	direction: 'download' | 'upload'
	/** The usewaft.app link this page opened, for "Open in the Waft app". */
	link?: string
	/** A transfer is running: closing the tab would stop it. */
	active?: boolean
	os?: Os | null
}) {
	const { t } = useTranslation()
	const headingId = useId()
	if (!IS_WEB) return null
	const inApp = link ? appLink(link) : undefined
	// iPhone and iPad have no app yet: the site lists what there is.
	const download =
		os && os !== 'ios'
			? t('browserLink.downloadFor', { os: t(`os.${os}`) })
			: t('browserLink.seeApps')
	return (
		<div className="flex flex-col gap-3">
			{active && (
				<p className="text-center font-medium text-sm" role="status">
					{t('browserLink.keepOpen')}
				</p>
			)}
			<StatusNotice
				tone="info"
				title={t(
					direction === 'download'
						? 'browserLink.downloadTitle'
						: 'browserLink.uploadTitle'
				)}
			>
				{t('browserLink.body')}
			</StatusNotice>
			<section
				aria-labelledby={headingId}
				className="flex flex-col gap-3 rounded-3xl border border-border p-4"
			>
				<h2 id={headingId} className="font-semibold">
					{t('browserLink.appTitle')}
				</h2>
				<p className="text-muted-foreground text-sm">
					{t('browserLink.appBody')}
				</p>
				<div className="flex flex-wrap gap-2">
					{/* A new tab: leaving this one would stop a transfer. */}
					<Button
						variant="outline"
						className="rounded-full"
						render={
							<a
								href={DOWNLOAD_URL}
								target="_blank"
								rel="noopener noreferrer"
							/>
						}
					>
						<DownloadSimpleIcon aria-hidden />
						{download}
					</Button>
					{/* Handing over mid-transfer would start it again in the app. */}
					{inApp && !active && (
						<Button
							variant="ghost"
							className="rounded-full"
							render={<a href={inApp} />}
						>
							<ArrowSquareOutIcon aria-hidden />
							{t('browserLink.openInApp')}
						</Button>
					)}
				</div>
			</section>
		</div>
	)
}
