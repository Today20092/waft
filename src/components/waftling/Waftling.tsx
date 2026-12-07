import { forwardRef, useEffect, useImperativeHandle, useRef } from 'react'
import { cn } from '@/lib/utils'
import { FlatRig } from '@/lib/waftling/flat'
import { SKIES } from '@/lib/waftling/palette'
import type { Mood, Recipe } from '@/lib/waftling/recipe'

type LiveRig = {
	body: FlatRig['body']
	set: (r: Recipe) => void
	mood: (m: Mood) => void
	destroy: () => void
}

/** What a screen can ask of a live Waftling. */
export type WaftlingHandle = { hop: () => void; react: (mood: Mood) => void }

/** A drifting sky (decorative). */
export function Sky({
	sky,
	still,
	className,
}: {
	sky: Recipe['sky']
	still?: boolean
	className?: string
}) {
	const [s0, s1, s2, s3] = SKIES[sky]
	return (
		<div
			aria-hidden
			data-still={still || undefined}
			className={cn('waft-sky', className)}
			style={
				{
					'--s0': s0,
					'--s1': s1,
					'--s2': s2,
					'--s3': s3,
				} as React.CSSProperties
			}
		>
			<i />
			<i />
			<i />
		</div>
	)
}

/**
 * A live Waftling: blinks, breathes, follows the pointer, hops when tapped
 * and stretches when dragged. It fills a round face.
 */
export const Waftling = forwardRef<
	WaftlingHandle,
	{
		recipe: Recipe
		mood?: Mood
		interactive?: boolean
		className?: string
	}
>(function Waftling({ recipe, mood = 'none', interactive, className }, ref) {
	const host = useRef<HTMLDivElement>(null)
	const rig = useRef<LiveRig>()
	const latest = useRef({ recipe, mood })
	latest.current = { recipe, mood }

	// A new rig only when the renderer changes; parts and moods update in place.
	// biome-ignore lint/correctness/useExhaustiveDependencies: recipe and mood are applied in place by the effects below
	useEffect(() => {
		const el = host.current
		if (!el) return
		let gone = false
		if (recipe.style === '3d') {
			// three.js loads only when a 3D face is on screen.
			void import('@/lib/waftling/toy3d').then(({ ToyRig }) => {
				if (gone) return
				const { recipe: r, mood: m } = latest.current
				try {
					rig.current = new ToyRig(el, r, m)
				} catch {
					// No WebGL (some Linux WebViews): the flat face instead of a blank one.
					rig.current = new FlatRig(el, { ...r, style: 'flat' }, m)
				}
			})
		} else rig.current = new FlatRig(el, recipe, mood)
		return () => {
			gone = true
			rig.current?.destroy()
			rig.current = undefined
		}
	}, [recipe.style])

	useEffect(() => rig.current?.set(recipe), [recipe])
	useEffect(() => rig.current?.mood(mood), [mood])

	useImperativeHandle(ref, () => ({
		hop: () => rig.current?.body.hop(1),
		react: (m) => rig.current?.mood(m),
	}))

	// Tap to hop; drag to stretch and lean, and it springs back on release.
	const drag = useRef<{ x: number; y: number; moved: number }>()
	const release = () => {
		const d = drag.current
		const body = rig.current?.body
		if (!d || !body) return
		if (d.moved < 6) body.hop(1)
		else body.wob += 0.07
		body.stretch = 0
		body.leanTarget = 0
		drag.current = undefined
	}
	const handlers = interactive
		? {
				onPointerDown: (e: React.PointerEvent<HTMLDivElement>) => {
					drag.current = { x: e.clientX, y: e.clientY, moved: 0 }
					const box = e.currentTarget.getBoundingClientRect()
					rig.current?.body.poke(
						(e.clientX - box.left) / box.width,
						(e.clientY - box.top) / box.height
					)
					e.currentTarget.setPointerCapture(e.pointerId)
				},
				onPointerMove: (e: React.PointerEvent<HTMLDivElement>) => {
					const d = drag.current
					const body = rig.current?.body
					if (!d || !body) return
					const dx = e.clientX - d.x
					const dy = e.clientY - d.y
					d.moved = Math.max(d.moved, Math.hypot(dx, dy))
					const scale = 200 / e.currentTarget.clientWidth
					body.stretch = Math.max(-0.28, Math.min(0.38, (-dy * scale) / 110))
					body.leanTarget = Math.max(-20, Math.min(20, dx * scale * 0.3))
				},
				onPointerUp: release,
				onPointerCancel: release,
			}
		: {}

	return (
		<div
			ref={host}
			aria-hidden
			{...handlers}
			className={cn(
				interactive && 'cursor-pointer touch-none select-none',
				recipe.style === 'flat'
					? 'absolute inset-x-[2%] top-[14%] -bottom-[10%]'
					: 'absolute inset-0',
				className
			)}
		/>
	)
})

/** A round face: the sky with a live Waftling in front. */
export const WaftlingFace = forwardRef<
	WaftlingHandle,
	{
		recipe: Recipe
		mood?: Mood
		interactive?: boolean
		className?: string
		label?: string
	}
>(function WaftlingFace({ recipe, mood, interactive, className, label }, ref) {
	return (
		<div
			role="img"
			aria-label={label}
			className={cn('relative isolate overflow-hidden rounded-full', className)}
		>
			<Sky sky={recipe.sky} />
			<Waftling
				ref={ref}
				recipe={recipe}
				mood={mood}
				interactive={interactive}
			/>
		</div>
	)
})
