import type { Body } from './physics'

/** Something drawn every frame: a flat or 3D Waftling. */
export type Rig = {
	host: HTMLElement
	body: Body
	draw: (dt: number) => void
	visible: boolean
}

const rigs = new Set<Rig>()
export const reducedMotion = () =>
	matchMedia('(prefers-reduced-motion: reduce)').matches
let frame = 0
let last = 0
let observer: IntersectionObserver | undefined
const byHost = new Map<Element, Rig>()

function tick(now: number) {
	// A frame's timestamp is when it started, which can be before `last` was set
	// on a busy restart; a backwards step blows up the springs (NaN squash).
	const dt = Math.max(0, Math.min(0.05, (now - last) / 1000))
	last = now
	for (const r of rigs)
		if (r.visible) {
			r.body.update(dt)
			r.draw(dt)
		}
	frame = rigs.size ? requestAnimationFrame(tick) : 0
}

// Eyes follow the pointer, wherever it is on screen.
function onPointer(e: PointerEvent) {
	for (const r of rigs) {
		if (!r.visible) continue
		const box = r.host.getBoundingClientRect()
		const dx = e.clientX - (box.left + box.width / 2)
		const dy = e.clientY - (box.top + box.height * 0.42)
		const dist = Math.hypot(dx, dy) || 1
		const reach = Math.min(1, dist / 320)
		r.body.lookTarget = { x: (dx / dist) * reach, y: (dy / dist) * reach }
		r.body.idle = 0
	}
}

/** Animates `rig` until the returned function is called. With reduced motion it is drawn once, still. */
export function animate(rig: Rig): () => void {
	rig.draw(0)
	if (reducedMotion()) return () => {}
	observer ??= new IntersectionObserver((entries) => {
		for (const e of entries) {
			const r = byHost.get(e.target)
			if (r) r.visible = e.isIntersecting
		}
	})
	if (!rigs.size) addEventListener('pointermove', onPointer, { passive: true })
	rigs.add(rig)
	byHost.set(rig.host, rig)
	observer.observe(rig.host)
	if (!frame) {
		last = performance.now()
		frame = requestAnimationFrame(tick)
	}
	return () => {
		rigs.delete(rig)
		byHost.delete(rig.host)
		observer?.unobserve(rig.host)
		if (!rigs.size) {
			removeEventListener('pointermove', onPointer)
			cancelAnimationFrame(frame)
			frame = 0
		}
	}
}
