import { motion } from 'motion/react'
import {
	Drawer,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'
import { spring } from '@/lib/motion'
import { PHOTO_SIZE } from '@/lib/photo'

// Fluent Emoji Flat, © Microsoft, MIT: https://github.com/microsoft/fluentui-emoji
const faces = Object.values(
	import.meta.glob<string>('@/assets/faces/*.svg', {
		eager: true,
		query: '?url',
		import: 'default',
	})
)

// Soft fills behind each face (canvas needs real colours, not classes).
const fills = ['#fecdd3', '#fde68a', '#a7f3d0', '#bae6fd', '#ddd6fe', '#d9f99d']
const fillAt = (i: number) => fills[i % fills.length]

/** A face drawn on its fill, as a photo data URL like `squarePhoto` makes. */
async function facePhoto(url: string, fill: string): Promise<string> {
	const image = new Image()
	image.src = url
	await image.decode()
	const canvas = document.createElement('canvas')
	canvas.width = canvas.height = PHOTO_SIZE
	const ctx = canvas.getContext('2d')
	if (!ctx) throw new Error("This browser can't edit images.")
	ctx.fillStyle = fill
	ctx.fillRect(0, 0, PHOTO_SIZE, PHOTO_SIZE)
	const side = PHOTO_SIZE * 0.66
	const at = (PHOTO_SIZE - side) / 2
	ctx.drawImage(image, at, at, side, side)
	return canvas.toDataURL('image/jpeg', 0.9)
}

/** A sheet of friendly faces to use instead of a photo. */
export function FacePicker({
	open,
	onOpenChange,
	onPick,
}: {
	open: boolean
	onOpenChange: (open: boolean) => void
	onPick: (photo: string) => void
}) {
	const { t } = useTranslation()
	return (
		<Drawer open={open} onOpenChange={onOpenChange}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('contacts.pickFace')}</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel>
					<div className="grid grid-cols-4 gap-3 pb-4">
						{faces.map((url, i) => (
							<motion.button
								key={url}
								type="button"
								aria-label={t('contacts.faceOption', { n: i + 1 })}
								initial={{ scale: 0.6, opacity: 0 }}
								animate={{ scale: 1, opacity: 1 }}
								transition={{ ...spring.bouncy, delay: i * 0.025 }}
								whileTap={{ scale: 0.9 }}
								className="grid aspect-square place-items-center rounded-full focus-visible:outline-2 focus-visible:outline-ring"
								style={{ background: fillAt(i) }}
								onClick={async () => onPick(await facePhoto(url, fillAt(i)))}
							>
								<img src={url} alt="" className="size-2/3" />
							</motion.button>
						))}
					</div>
				</DrawerPanel>
			</DrawerPopup>
		</Drawer>
	)
}
