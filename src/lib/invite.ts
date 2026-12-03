import { IS_TAURI } from '@/lib/platform'

// Must match the core's CODE_ALPHABET (contacts.rs): no 0/O, 1/I/L or U.
const CODE_CHARS = /[23456789ABCDEFGHJKMNPQRSTVWXYZ]/g
const CODE_LENGTH = 8

const looksLikeLink = (text: string) => /pair#|:\/\/|usewaft\.app/i.test(text)

/**
 * What the invite field shows for what was typed or pasted: a link as is, or
 * a code shaped like the one on the other screen (ABCD-EFGH). Lowercase is
 * raised, characters a code never has are dropped, the dash goes in by itself.
 */
export function formatInvite(input: string): string {
	const text = input.trim()
	if (looksLikeLink(text)) return text
	const chars = (text.toUpperCase().match(CODE_CHARS) ?? [])
		.join('')
		.slice(0, CODE_LENGTH)
	return chars.length > 4 ? `${chars.slice(0, 4)}-${chars.slice(4)}` : chars
}

/** A complete code or a pairing link: ready to send. */
export function inviteKind(value: string): 'code' | 'link' | null {
	if (looksLikeLink(value)) return value.includes('pair#') ? 'link' : null
	return value.replace('-', '').length === CODE_LENGTH ? 'code' : null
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
	const value = formatInvite(text)
	return inviteKind(value) ? value : null
}
