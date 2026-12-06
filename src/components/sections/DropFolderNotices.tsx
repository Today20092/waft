import { useEffect, useRef } from 'react'
import { toastManager } from '@/components/ui/toast'
import {
	type PendingDropFile,
	useClient,
	useContacts,
	useDropFolderPending,
	useDropFolders,
	type WaftClient,
} from '@/core'
import { t } from '@/i18n'

/** Skips a waiting Drop folder file, or says it had already gone. */
export function unsendDropFile(client: WaftClient, file: PendingDropFile) {
	void client.unsendDropFile(file.folder, file.path).catch(() =>
		toastManager.add({
			title: t('dropFolder.unsendLate', { file: file.name }),
		})
	)
}

/**
 * On every screen: "Sending report.pdf to Sara" with Unsend while a new Drop
 * folder file waits to go. Closes once it went, was unsent, or its folder paused.
 */
export function DropFolderNotices() {
	const client = useClient()
	const pending = useDropFolderPending().data ?? []
	const folders = useDropFolders().data ?? []
	const contacts = useContacts().data ?? []
	const shown = useRef(new Map<string, string>())

	useEffect(() => {
		const keys = new Set<string>()
		for (const file of pending) {
			const folder = folders.find((f) => f.id === file.folder)
			if (!folder || folder.paused || folder.declined) continue
			const key = `${file.folder}\n${file.path}`
			keys.add(key)
			if (shown.current.has(key)) continue
			const name = contacts.find((c) => c.id === folder.contact)?.name ?? ''
			const id = toastManager.add({
				title: t('dropFolder.sendingFile', { file: file.name, name }),
				// Closed below when the file leaves the list.
				timeout: 0,
				actionProps: {
					children: t('dropFolder.unsend'),
					'aria-label': t('dropFolder.unsendLabel', { file: file.name }),
					onClick: () => unsendDropFile(client, file),
				},
			})
			shown.current.set(key, id)
		}
		for (const [key, id] of shown.current) {
			if (keys.has(key)) continue
			toastManager.close(id)
			shown.current.delete(key)
		}
	}, [pending, folders, contacts, client])

	return null
}
