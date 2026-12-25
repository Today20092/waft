// Where each feature's seed sits on the dandelion. Shipped seeds fill the head from the middle
// out, oldest first, so every release makes it grow. Seeds of the next release sit on its rim, and
// the rest drift away on the wind: being built closest, ideas furthest.
import type { Feature, State } from './features'

export const view = { width: 610, height: 620 }
export const head = { x: 228, y: 372, radius: 166 }

export interface Seed {
	feature: Feature
	x: number
	y: number
	/** Degrees to turn the seed's tuft; 0 points up. */
	turn: number
}

const GOLDEN = 2.399963 // radians: the angle real seed heads grow by
// Degrees around the head, 0 to the right and 90 down: a radius, then the arc to spread over.
const arcs: Partial<Record<State, [number, number, number]>> = {
	next: [198, 128, 288],
	building: [244, -72, 6],
	planned: [298, -80, 10],
	idea: [346, -80, 6],
}

export function placeSeeds(features: Feature[]): Seed[] {
	const round = (n: number) => Math.round(n * 10) / 10
	const at = (feature: Feature, radius: number, angle: number) => ({
		feature,
		x: round(head.x + radius * Math.cos(angle)),
		y: round(head.y + radius * Math.sin(angle)),
	})
	return (['shipped', 'next', 'building', 'planned', 'idea'] as const).flatMap(
		(state) => {
			const own = features.filter((f) => f.state === state)
			const arc = arcs[state]
			return own.map((feature, i) => {
				if (!arc) {
					const radius =
						44 + (head.radius - 44) * Math.sqrt((i + 0.5) / own.length)
					const angle = i * GOLDEN
					return {
						...at(feature, radius, angle),
						turn: round((angle * 180) / Math.PI + 90) % 360,
					}
				}
				const [radius, from, to] = arc
				const degrees = from + ((to - from) * (i + 0.5)) / own.length
				return {
					...at(feature, radius, (degrees * Math.PI) / 180),
					// On the rim a tuft points outwards; in the air every seed leans with the wind.
					turn: state === 'next' ? round(degrees + 90) : 24 + ((i * 7) % 3) * 6,
				}
			})
		}
	)
}
