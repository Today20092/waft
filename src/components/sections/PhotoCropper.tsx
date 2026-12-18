import { useEffect, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'
import { PHOTO_SIZE } from '@/lib/photo'

const BOX = 240 // the crop circle on screen, px
const MAX_ZOOM = 4

type View = { zoom: number; x: number; y: number }

/** Keeps the picture covering the whole circle. */
function clamp(v: View, w: number, h: number): View {
	const zoom = Math.min(MAX_ZOOM, Math.max(1, v.zoom))
	const scale = (BOX / Math.min(w, h)) * zoom
	return {
		zoom,
		x: Math.min(0, Math.max(BOX - w * scale, v.x)),
		y: Math.min(0, Math.max(BOX - h * scale, v.y)),
	}
}

/** Zooms around a point in the circle, so what's under the finger stays put. */
function zoomAt(
	v: View,
	zoom: number,
	px: number,
	py: number,
	w: number,
	h: number
) {
	const k = Math.min(MAX_ZOOM, Math.max(1, zoom)) / v.zoom
	return clamp(
		{ zoom: v.zoom * k, x: px - (px - v.x) * k, y: py - (py - v.y) * k },
		w,
		h
	)
}

/** Drag to move and pinch, scroll or slide to zoom, then save the circle as the photo. */
export function PhotoCropper({
	file,
	onCancel,
	onCrop,
}: {
	file: File | undefined
	onCancel: () => void
	onCrop: (photo: string) => void
}) {
	const { t } = useTranslation()
	const [preview, setPreview] = useState<{
		image: HTMLImageElement
		file: File
	}>()
	const image = preview?.file === file ? preview?.image : undefined
	const crop = useRef<HTMLCanvasElement | null>(null)
	const [view, setView] = useState<View>({ zoom: 1, x: 0, y: 0 })
	const [failed, setFailed] = useState(false)
	const pointers = useRef(new Map<number, { x: number; y: number }>())

	useEffect(() => {
		if (!file) return
		const url = URL.createObjectURL(file)
		let active = true
		const img = new Image()
		img.src = url
		setFailed(false)
		img
			.decode()
			.then(() => {
				if (!active) return
				setPreview({ image: img, file })
				const scale = BOX / Math.min(img.naturalWidth, img.naturalHeight)
				// Start centred.
				setView({
					zoom: 1,
					x: (BOX - img.naturalWidth * scale) / 2,
					y: (BOX - img.naturalHeight * scale) / 2,
				})
			})
			.catch(() => {
				if (active) setFailed(true)
			})
		return () => {
			active = false
			URL.revokeObjectURL(url)
		}
	}, [file])

	const w = image?.naturalWidth ?? 1
	const h = image?.naturalHeight ?? 1
	const scale = (BOX / Math.min(w, h)) * view.zoom
	const local = (e: React.PointerEvent | React.WheelEvent) => {
		const r = e.currentTarget.getBoundingClientRect()
		return { x: e.clientX - r.left, y: e.clientY - r.top }
	}

	const onPointerMove = (e: React.PointerEvent) => {
		const prev = pointers.current.get(e.pointerId)
		if (!prev) return
		const now = local(e)
		const others = [...pointers.current.entries()].filter(
			([id]) => id !== e.pointerId
		)
		if (others.length === 1) {
			// Pinch: zoom by the change in distance, around the midpoint.
			const o = others[0][1]
			const before = Math.hypot(prev.x - o.x, prev.y - o.y)
			const after = Math.hypot(now.x - o.x, now.y - o.y)
			if (before > 0)
				setView((v) =>
					zoomAt(
						v,
						v.zoom * (after / before),
						(now.x + o.x) / 2,
						(now.y + o.y) / 2,
						w,
						h
					)
				)
		} else {
			setView((v) =>
				clamp({ ...v, x: v.x + now.x - prev.x, y: v.y + now.y - prev.y }, w, h)
			)
		}
		pointers.current.set(e.pointerId, now)
	}

	// Render the same pixels we save, without putting a file URL into the preview.
	const draw = (canvas: HTMLCanvasElement | null) => {
		crop.current = canvas
		if (!image) return
		const ctx = canvas?.getContext('2d')
		if (!ctx) return
		ctx.clearRect(0, 0, PHOTO_SIZE, PHOTO_SIZE)
		const side = BOX / scale
		ctx.drawImage(
			image,
			-view.x / scale,
			-view.y / scale,
			side,
			side,
			0,
			0,
			PHOTO_SIZE,
			PHOTO_SIZE
		)
	}

	return (
		<Drawer open={!!file} onOpenChange={(open) => !open && onCancel()}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('contacts.crop.title')}</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel
					className="flex flex-col items-center gap-4"
					scrollable={false}
				>
					{failed ? (
						<p className="text-muted-foreground text-sm">
							{t('contacts.photoFailed')}
						</p>
					) : (
						<>
							<div
								role="img"
								aria-label={t('contacts.crop.area')}
								// biome-ignore lint/a11y/noNoninteractiveTabindex: arrow keys move the photo, like dragging
								tabIndex={0}
								// Dragging the photo mustn't drag the sheet.
								data-base-ui-swipe-ignore
								className="relative touch-none overflow-hidden rounded-full bg-muted outline-offset-4 focus-visible:outline-2 focus-visible:outline-ring"
								style={{ width: BOX, height: BOX }}
								onPointerDown={(e) => {
									e.currentTarget.setPointerCapture(e.pointerId)
									pointers.current.set(e.pointerId, local(e))
								}}
								onPointerMove={onPointerMove}
								onPointerUp={(e) => pointers.current.delete(e.pointerId)}
								onPointerCancel={(e) => pointers.current.delete(e.pointerId)}
								onWheel={(e) => {
									const p = local(e)
									setView((v) =>
										zoomAt(
											v,
											v.zoom * (e.deltaY < 0 ? 1.1 : 1 / 1.1),
											p.x,
											p.y,
											w,
											h
										)
									)
								}}
								onKeyDown={(e) => {
									const d = {
										ArrowLeft: [8, 0],
										ArrowRight: [-8, 0],
										ArrowUp: [0, 8],
										ArrowDown: [0, -8],
									}[e.key]
									if (!d) return
									e.preventDefault()
									setView((v) =>
										clamp({ ...v, x: v.x + d[0], y: v.y + d[1] }, w, h)
									)
								}}
							>
								{image && (
									<canvas
										ref={draw}
										aria-hidden
										className="size-full"
										width={PHOTO_SIZE}
										height={PHOTO_SIZE}
									/>
								)}
							</div>
							<input
								type="range"
								min={1}
								max={MAX_ZOOM}
								step={0.01}
								value={view.zoom}
								aria-label={t('contacts.crop.zoom')}
								onChange={(e) =>
									setView((v) =>
										zoomAt(v, Number(e.target.value), BOX / 2, BOX / 2, w, h)
									)
								}
								className="w-full max-w-60 accent-primary"
							/>
						</>
					)}
				</DrawerPanel>
				<DrawerFooter>
					<Button
						size="lg"
						className="w-full rounded-full"
						disabled={!image}
						onClick={() => {
							if (crop.current)
								onCrop(crop.current.toDataURL('image/jpeg', 0.85))
						}}
					>
						{t('contacts.crop.use')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
