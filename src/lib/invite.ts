import { IS_TAURI } from '@/lib/platform'

// A PeerDrop code (v2 §11.2): a number from 1 to 999, then three words.
const CODE = /^[1-9]\d{0,2}(-[a-z]+){3}$/

const looksLikeLink = (text: string) => /pair#|:\/\/|usewaft\.app/i.test(text)

/**
 * What the invite field shows for what was typed or pasted: a link as is, or
 * a code shaped like the one on the other screen (417-apple-river-stone).
 * Capitals are lowered, spaces become dashes, other characters are dropped.
 */
export function formatInvite(input: string): string {
	const text = input.trimStart()
	if (looksLikeLink(text)) return text.trim()
	return text
		.toLowerCase()
		.replace(/[^a-z0-9\s-]/g, '')
		.replace(/[\s-]+/g, '-')
		.replace(/^-/, '')
}

/** A complete code or a pairing link: ready to send. */
export function inviteKind(value: string): 'code' | 'link' | null {
	if (looksLikeLink(value)) return value.includes('pair#') ? 'link' : null
	return CODE.test(value) ? 'code' : null
}

/**
 * The clipboard's text, or null if it can't be read or is empty.
 * `quiet` never prompts: in a browser it reads only when already allowed.
 */
export async function readClipboard(quiet = false): Promise<string | null> {
	try {
		if (IS_TAURI) {
			const { readText } = await import('@tauri-apps/plugin-clipboard-manager')
			return (await readText()) || null
		}
		if (quiet) {
			const state = await navigator.permissions
				.query({ name: 'clipboard-read' as PermissionName })
				.then((p) => p.state)
			if (state !== 'granted') return null
		}
		return (await navigator.clipboard.readText()) || null
	} catch {
		return null
	}
}

/** The clipboard's text if it holds a pairing code or link, formatted. */
export async function clipboardInvite(quiet: boolean): Promise<string | null> {
	const text = await readClipboard(quiet)
	// A long copied text that merely contains a code isn't an invite.
	if (!text || text.length > 2000) return null
	const value = formatInvite(text.trim())
	return inviteKind(value) ? value : null
}
