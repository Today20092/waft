import { getSelectedFinderItems } from '@raycast/api'
import { SendTo } from './send-to'

export default function Command() {
	return <SendTo what={selected} />
}

async function selected() {
	// Refuses when Finder isn't the app in front.
	const items = await getSelectedFinderItems().catch(() => [])
	if (items.length === 0) return null
	const title =
		items.length === 1 ? 'Send 1 Item to' : `Send ${items.length} Items to`
	return { title, args: ['--', ...items.map((item) => item.path)] }
}
