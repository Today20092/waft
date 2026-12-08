import { useClient } from '@/core'
import { IS_ANDROID, IS_TAURI } from '@/lib/platform'

/**
 * Shares a link through the share sheet, or null where there is none. Android's
 * WebView has no Web Share, so the app opens the sheet itself.
 */
export function useShare(): ((url: string) => Promise<unknown>) | null {
	const client = useClient()
	if (IS_TAURI && IS_ANDROID) return (url) => client.shareText(url)
	return typeof navigator.share === 'function'
		? (url) => navigator.share({ url })
		: null
}
