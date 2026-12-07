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
 * overshoots and wobbles. `hop` scales jumps; `breath` the idle breathing rate;
 * `rebound` how much of a landing comes back as a second, smaller bounce.
 */
export const FEEL = {
	calm: { k: 120, d: 20, hop: 0.6, breath: 1.6, wobble: 0.5, rebound: 0 },
	smooth: { k: 230, d: 30, hop: 0.8, breath: 2.2, wobble: 0.7, rebound: 0.1 },
	bouncy: { k: 300, d: 9, hop: 1, breath: 2.6, wobble: 1.2, rebound: 0.24 },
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

/** Small idle actions, picked on a timer so the character never repeats itself back to back. */
const FIDGETS = ['glance', 'wiggle', 'stretch', 'hop', 'spin'] as const
type Fidget = (typeof FIDGETS)[number]
const FIDGET_TIME: Record<Fidget, number> = {
	glance: 1.6,
	wiggle: 0.9,
	stretch: 0.9,
	hop: 0.6,
	spin: 1,
}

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
	/** 0–1 through a full turn on the spot (a fidget); renderers that can't turn ignore it. */
	spin = 0
	/** A dent where it was poked, springing back with a wobble; `pokeAt` is 0–1 across its box. */
	dent = { x: 0, v: 0 }
	pokeAt = { u: 0.5, v: 0.5 }
	emit: (kind: Particle, n: number) => void = () => {}
	private act?: { kind: Fidget; t0: number }
	private actStretch = 0
	private lastFidget?: Fidget
	private fidgetAt = 3 + Math.random() * 4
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

	/** A finger pressed it at `u`, `v` (0–1 across its box): it squishes there first. */
	poke(u: number, v: number) {
		this.pokeAt = { u, v }
		this.dent.v += 8
		this.sq.v -= 1.2
		this.extra.v += 40
		this.idle = 0
	}

	private fidget(kind: Fidget) {
		this.act = { kind, t0: this.t }
		this.lastFidget = kind
		if (kind === 'hop') this.hop(0.45)
		if (kind === 'spin') this.hop(0.7)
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
			// Gravity eases off near the top of the arc, so it hangs for a beat.
			this.vy += (Math.abs(this.vy) < 140 ? 800 : 1500) * dt
			this.y += this.vy * dt
			if (this.y >= 0) {
				const impact = this.vy
				this.y = 0
				this.vy = 0
				this.sq.v -= impact * 0.0045
				this.wob = Math.min(0.09, this.wob + impact * 0.00009 * f.wobble)
				if (f.rebound && impact > 280) {
					this.vy = -impact * f.rebound
					this.y = -0.001
				}
			}
		}
		// Idle, it tilts its head toward what it looks at, after the eyes get there.
		if (m === 'none' && this.energy !== 'still')
			this.leanTarget = this.look.x * 6
		this.act ??= this.nextFidget(t)
		this.actStretch = 0
		this.spin = 0
		if (this.act) this.acting(t, this.act)
		step(this.sq, 1 + this.stretch + this.actStretch, f.k, f.d, dt)
		step(this.dent, 0, 160, 7, dt)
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
				// Shuts fast and opens slower; fully shut 0.06 s in.
				const p = this.blinking / 0.2
				this.blink =
					p < 0.3
						? 1 - (p / 0.3) * 0.95
						: p < 1
							? 0.05 + ((p - 0.3) / 0.7) * 0.95
							: 1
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
		if (this.energy !== 'still' && this.idle > 2.5 && Math.random() < dt * 0.35)
			this.lookTarget = {
				x: Math.random() * 2 - 1,
				y: Math.random() * 1.2 - 0.6,
			}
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
		// Excited, it can't keep still: a fast, tiny shiver.
		if (m === 'excited') sy *= 1 + 0.012 * Math.sin(t * 75)
		if (this.y < 0) sy *= 1 + clamp(-this.vy * 0.00035, -0.08, 0.16)
		this.sy = sy
		// Squash and stretch keep the volume.
		this.sx = 1 / Math.sqrt(sy)
	}

	private nextFidget(t: number): typeof this.act {
		if (this.energy === 'still' || this.mood !== 'none') return
		if (this.idle < 2 || t < this.fidgetAt) return
		this.fidgetAt = t + 4 + Math.random() * 5
		// Lively characters keep their feet on the ground; playful ones hop and spin too.
		const pool = FIDGETS.filter(
			(k) =>
				k !== this.lastFidget &&
				(this.energy === 'playful' || (k !== 'hop' && k !== 'spin'))
		)
		this.fidget(pool[Math.floor(Math.random() * pool.length)])
		return this.act
	}

	private acting(t: number, act: { kind: Fidget; t0: number }) {
		const p = (t - act.t0) / FIDGET_TIME[act.kind]
		if (p >= 1) {
			if (act.kind === 'glance') this.lookTarget = { x: 0, y: 0 }
			this.act = undefined
			return
		}
		if (act.kind === 'glance')
			this.lookTarget = { x: p < 0.5 ? -0.85 : 0.85, y: -0.15 }
		else if (act.kind === 'wiggle')
			this.leanTarget = Math.sin(p * Math.PI * 5) * 9 * (1 - p)
		else if (act.kind === 'stretch')
			this.actStretch = 0.17 * Math.sin(Math.PI * Math.min(1, p * 1.25))
		else if (act.kind === 'spin') {
			const s = clamp((p - 0.12) / 0.6, 0, 1)
			this.spin = s * s * (3 - 2 * s)
		}
	}
}
