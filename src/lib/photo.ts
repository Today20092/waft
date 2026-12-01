import { useSettings } from '@/core'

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

/** My profile photo as a data URL, from Settings (the core shares it on connect). */
export function useMyPhoto(): string | undefined {
	return useSettings().data?.photo ?? undefined
}
