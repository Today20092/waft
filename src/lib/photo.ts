import { useSettings } from '@/core'

export const PHOTO_SIZE = 256

/** My profile photo as a data URL, from Settings (the core shares it on connect). */
export function useMyPhoto(): string | undefined {
	return useSettings().data?.photo ?? undefined
}
