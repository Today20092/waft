import { type BrowserContext, expect, type Page } from '@playwright/test'

// Content that moves by itself makes people tap the wrong thing. Chrome reports each
// move, and whether it came within half a second of a tap (those are left out).
// Phone and desktop layouts the browser never draws are out of its sight.

interface Move {
	text: string
	from: string
	to: string
	page: string
}
type Watched = { moves: Move[]; read: () => void }
type LayoutShift = PerformanceEntry & {
	hadRecentInput: boolean
	sources: {
		node: Node | null
		previousRect: DOMRectReadOnly
		currentRect: DOMRectReadOnly
	}[]
}

/** Records what moves on every page of the context. Call it before the first page opens. */
export const watchMoves = (context: BrowserContext) =>
	context.addInitScript(() => {
		const moves: Move[] = []
		const at = (r: DOMRectReadOnly) => `${Math.round(r.x)},${Math.round(r.y)}`
		const add = (entries: PerformanceEntryList) => {
			for (const entry of entries as LayoutShift[]) {
				if (entry.hadRecentInput) continue
				for (const { node, previousRect: a, currentRect: b } of entry.sources) {
					// Growing from a fixed edge isn't a move: both edges have to shift,
					// by at least a line of small text.
					const moved = Math.max(
						Math.min(Math.abs(b.left - a.left), Math.abs(b.right - a.right)),
						Math.min(Math.abs(b.top - a.top), Math.abs(b.bottom - a.bottom))
					)
					const text = node?.textContent?.trim().slice(0, 60)
					if (moved >= 16 && text)
						moves.push({
							text,
							from: at(a),
							to: at(b),
							page: location.pathname,
						})
				}
			}
		}
		const observer = new PerformanceObserver((list) => add(list.getEntries()))
		observer.observe({ type: 'layout-shift', buffered: true })
		;(window as unknown as { watched: Watched }).watched = {
			moves,
			read: () => add(observer.takeRecords()),
		}
	})

/**
 * Fails when something moved by itself since the last call. `expected` matches the
 * start of what may move in that stretch; say why where you pass it.
 */
export async function expectStill(page: Page, expected?: RegExp) {
	const moves = await page.evaluate(() => {
		const { watched } = window as unknown as { watched: Watched }
		watched.read()
		return watched.moves.splice(0)
	})
	expect
		.soft(
			moves.filter(({ text }) => !expected?.test(text)),
			'content moved by itself; hold its space from the start (CODING_STANDARDS.md, "UI and components")'
		)
		.toEqual([])
}
