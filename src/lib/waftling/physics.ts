import type { Mood, Recipe } from './recipe'

type Spring = { x: number; v: number }
const step = (s: Spring, target: number, k: number, d: number, dt: number) => {
	s.v += (-k * (s.x - target) - d * s.v) * dt
	s.x += s.v * dt
}
const clamp = (v: number, a: number, b: number) => Math.max(a, Math.min(b, v))

/**
 * How each feel eases. `k` is stiffness and `d` damping of the squash spring:
 * calm eases in and out slowly, smooth settles without overshoot, bouncy
 * overshoots and wobbles. `hop` scales jumps; `breath` the idle breathing rate.
 */
export const FEEL = {
	calm: { k: 120, d: 20, hop: 0.6, breath: 1.6, wobble: 0.5 },
	smooth: { k: 230, d: 30, hop: 0.8, breath: 2.2, wobble: 0.7 },
	bouncy: { k: 300, d: 9, hop: 1, breath: 2.6, wobble: 1.2 },
} as const

/** The squash spring's response to a step, as points 0–1 over one second (for the feel cards). */
export function feelCurve(
	feel: Recipe['feel'],
	samples = 48
): [number, number][] {
	const { k, d } = FEEL[feel]
	const s = { x: 0, v: 0 }
	const out: [number, number][] = []
	const dt = 1 / 240
	for (let i = 0; i <= samples; i++) {
		out.push([i / samples, s.x])
		for (let j = 0; j < 240 / samples; j++) step(s, 1, k, d, dt)
	}
	return out
}

export type Particle = 'heart' | 'spark' | 'z'

/**
 * The body every Waftling renderer shares: hops with anticipation, squash
 * and stretch that keeps volume, a lagging spring for the extra on top,
 * blinking and eyes that follow the pointer.
 */
export class Body {
	y = 0
	vy = 0
	sq = { x: 1, v: 0 }
	lean = { x: 0, v: 0 }
	extra = { x: 0, v: 0 }
	wob = 0
	t = Math.random() * 10
	stretch = 0
	leanTarget = 0
	blink = 1
	look = { x: 0, y: 0 }
	lookTarget = { x: 0, y: 0 }
	idle = 3
	mood: Mood = 'none'
	sx = 1
	sy = 1
	feel: Recipe['feel'] = 'bouncy'
	energy: Recipe['energy'] = 'lively'
	emit: (kind: Particle, n: number) => void = () => {}
	private nextBlink = 1 + Math.random() * 3
	private blinking = -1
	private moodTime = 0
	private hopAt = 0
	private hopPower = 1

	hop(power = 1) {
		if (this.y < 0 || this.hopAt) return
		const p = power * FEEL[this.feel].hop
		this.sq.v -= 3.2 * p
		this.hopAt = this.t + 0.09
		this.hopPower = p
	}

	setMood(mood: Mood) {
		this.mood = mood
		this.moodTime = 0
		this.leanTarget = 0
		// Every mood change is a take: a squash and a blink, then the new face lands.
		this.sq.v -= 1.6
		this.blinking = 0
		if (mood === 'surprised') {
			this.hop(0.9)
			this.emit('spark', 6)
		}
		if (mood === 'excited' || mood === 'happy') this.hop(0.7)
		if (mood === 'love') this.emit('heart', 3)
		if (mood === 'sleepy') this.emit('z', 1)
	}

	update(dt: number) {
		this.t += dt
		const t = this.t
		const f = FEEL[this.feel]
		const m = this.mood
		if (this.hopAt && t >= this.hopAt) {
			this.vy = -430 * this.hopPower
			this.sq.v += 5 * this.hopPower
			this.hopAt = 0
		}
		if (this.y < 0 || this.vy < 0) {
			this.vy += 1500 * dt
			this.y += this.vy * dt
			if (this.y >= 0) {
				const impact = this.vy
				this.y = 0
				this.vy = 0
				this.sq.v -= impact * 0.0045
				this.wob = Math.min(0.09, this.wob + impact * 0.00009 * f.wobble)
			}
		}
		// Idle, it tilts its head toward what it looks at, after the eyes get there.
		if (m === 'none' && this.energy !== 'still')
			this.leanTarget = this.look.x * 6
		step(this.sq, 1 + this.stretch, f.k, f.d, dt)
		step(this.lean, this.leanTarget, f.k * 0.45, f.d * 0.9, dt)
		step(
			this.extra,
			-this.lean.x * 1.3 + this.vy * 0.035 + Math.sin(t * 1.7) * 3,
			90,
			5 + f.d * 0.15,
			dt
		)
		this.wob *= Math.exp(-dt * 3.2)

		if (m === 'sleepy') this.blink = 1
		else {
			if (this.blinking < 0 && t > this.nextBlink) this.blinking = 0
			if (this.blinking >= 0) {
				this.blinking += dt
				const p = this.blinking / 0.16
				this.blink = p < 0.5 ? 1 - p * 1.8 : p < 1 ? 0.1 + (p - 0.5) * 1.8 : 1
				if (p >= 1) {
					this.blinking = -1
					this.blink = 1
					// Now and then a double blink.
					this.nextBlink =
						t + (Math.random() < 0.2 ? 0.12 : 2 + Math.random() * 3.5)
				}
			}
		}

		this.idle += dt
		if (this.energy !== 'still' && this.idle > 2.5 && Math.random() < dt * 0.9)
			this.lookTarget = {
				x: Math.random() * 2 - 1,
				y: Math.random() * 1.2 - 0.6,
			}
		if (
			this.energy === 'playful' &&
			m === 'none' &&
			this.idle > 4 &&
			Math.random() < dt * 0.25
		)
			this.hop(0.45)
		const ease = Math.min(1, dt * 12)
		this.look.x += (this.lookTarget.x - this.look.x) * ease
		this.look.y += (this.lookTarget.y - this.look.y) * ease

		this.moodTime += dt
		if (m === 'happy' && this.moodTime > 1.4) {
			this.moodTime = 0
			this.hop(0.5)
		}
		if (m === 'excited' && this.moodTime > 0.6) {
			this.moodTime = 0
			this.hop(0.75)
			this.emit('spark', 3)
		}
		if (m === 'love') {
			this.leanTarget = Math.sin(t * 2) * 7
			if (this.moodTime > 0.75) {
				this.moodTime = 0
				this.emit('heart', 1)
			}
		}
		if (m === 'sleepy') {
			this.leanTarget = Math.sin(t * 0.6) * 4
			if (this.moodTime > 1.6) {
				this.moodTime = 0
				this.emit('z', 1)
			}
		}

		const sleepy = m === 'sleepy'
		const breath =
			1 + (sleepy ? 0.035 : 0.018) * Math.sin(t * (sleepy ? 1.3 : f.breath))
		let sy = this.sq.x * breath
		if (this.y < 0) sy *= 1 + clamp(-this.vy * 0.00035, -0.08, 0.16)
		this.sy = sy
		// Squash and stretch keep the volume.
		this.sx = 1 / Math.sqrt(sy)
	}
}
