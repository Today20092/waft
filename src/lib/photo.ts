import { useSyncExternalStore } from 'react'

export const PHOTO_SIZE = 256

/**
 * Crops an image to its centred square and scales it to `size` px, as a JPEG
 * data URL small enough to store and send to contacts (~15 KB).
 */
export async function squarePhoto(
	file: Blob,
	size = PHOTO_SIZE
): Promise<string> {
	const image = await createImageBitmap(file)
	const side = Math.min(image.width, image.height)
	const canvas = document.createElement('canvas')
	canvas.width = canvas.height = size
	const ctx = canvas.getContext('2d')
	if (!ctx) throw new Error("This browser can't edit images.")
	ctx.drawImage(
		image,
		(image.width - side) / 2,
		(image.height - side) / 2,
		side,
		side,
		0,
		0,
		size,
		size
	)
	image.close()
	return canvas.toDataURL('image/jpeg', 0.85)
}

// shortcut: the photo lives in this device's localStorage. Move it into the
// core (Settings or a Profile module) so it syncs to my devices and contacts
// see it, once the core carries profile photos.
const KEY = 'waft:profile-photo'
const listeners = new Set<() => void>()

function read(): string | undefined {
	try {
		return localStorage.getItem(KEY) ?? undefined
	} catch {
		return undefined
	}
}

/** Sets or (with undefined) removes my photo. */
export function setMyPhoto(photo: string | undefined) {
	try {
		if (photo) localStorage.setItem(KEY, photo)
		else localStorage.removeItem(KEY)
	} finally {
		for (const listener of listeners) listener()
	}
}

/** My profile photo as a data URL, kept in step across screens. */
export function useMyPhoto(): string | undefined {
	return useSyncExternalStore((listener) => {
		listeners.add(listener)
		return () => listeners.delete(listener)
	}, read)
}
