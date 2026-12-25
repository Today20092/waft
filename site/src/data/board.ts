// The roadmap's one source: the public repo's issues by board label, served by
// api.usewaft.app/ideas (docs/feedback.md). The board reads it live, and the
// features (featureCollection.ts) when the site builds.
import { site } from './site'

export interface Card {
	number: number
	title: string
	url: string
	/** 👍 on the issue; the API sorts open columns by it. */
	votes: number
	reason?: string
}
export type Board = Record<
	'heard' | 'planned' | 'building' | 'done' | 'notDoing',
	Card[]
>

export const boardUrl = `${site.api}/ideas`

export const loadBoard = (signal?: AbortSignal): Promise<Board> =>
	fetch(boardUrl, { signal }).then((res) =>
		res.ok ? (res.json() as Promise<Board>) : Promise.reject(res.status)
	)
