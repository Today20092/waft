import type { Contact as Face } from '@/components/sections/ContactFace'
import type { Contact, ItemSummary, Route } from '@/core'
import { t } from '@/i18n'

const units = ['B', 'KB', 'MB', 'GB', 'TB']

/** 1536 -> "1.5 KB". */
export function formatFileSize(bytes: number): string {
	let value = bytes
	let unit = 0
	while (value >= 1024 && unit < units.length - 1) {
		value /= 1024
		unit++
	}
	return `${unit === 0 ? value : value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`
}

/** A contact as the face components draw it. */
export function toFace(contact: Contact): Face {
	// TODO(waft): photos and device type once Contacts carries them.
	return {
		name: contact.name,
		presence:
			contact.kind === 'myDevice'
				? 'mine'
				: contact.online
					? 'online'
					: 'offline',
	}
}

/** Last path segment, for either slash. */
export function baseName(path: string): string {
	return path.split(/[\\/]/).filter(Boolean).pop() ?? path
}

/** "photo.jpg" or "photo.jpg + 3". */
export function itemsTitle(items: ItemSummary[]): string {
	const first = items[0]?.name ?? t('history.row.unknownItem')
	return items.length > 1 ? `${first} + ${items.length - 1}` : first
}

export function routeLabel(route: Route): string {
	return t(
		route === 'local'
			? 'sendScreen.routeLocal'
			: route === 'direct'
				? 'sendScreen.routeDirect'
				: 'sendScreen.routeRelay'
	)
}

export async function copyText(text: string): Promise<void> {
	await navigator.clipboard.writeText(text)
}
