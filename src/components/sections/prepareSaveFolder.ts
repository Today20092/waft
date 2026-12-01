import { toastManager } from '@/components/ui/toast'
import { t } from '@/i18n'
import { allowSaveFolder } from '@/lib/browser-save'
import { IS_WEB } from '@/lib/platform'

/**
 * Call from the click that starts a receive, without awaiting it. In a browser
 * it asks for the remembered save folder again, and says so if downloads it is.
 */
export async function prepareSaveFolder() {
	if (!IS_WEB) return
	const name = await allowSaveFolder()
	if (name)
		toastManager.add({
			title: t('receiveScreen.savingToDownloads'),
			description: t('receiveScreen.folderUnavailable', { name }),
			type: 'warning',
		})
}
