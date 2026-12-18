import { CheckIcon } from '@phosphor-icons/react'
import { useId, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import { errorMessage } from '@/core'
import { useTranslation } from '@/i18n'
import { animals } from '@/lib/animals'

function animalName(id: string) {
	return id.charAt(0).toUpperCase() + id.slice(1).replaceAll('-', ' ')
}

export default function FacePicker({
	open,
	photo,
	onOpenChange,
	wearer,
	onPick,
}: {
	open: boolean
	photo?: string | null
	onOpenChange: (open: boolean) => void
	wearer?: string
	onPick: (photo: string) => Promise<unknown>
}) {
	const { t } = useTranslation()

	const [choice, setChoice] = useState<(typeof animals)[number]>()
	const selected = choice ?? animals.find((animal) => animal.url === photo)
	const [saving, setSaving] = useState(false)

	async function save() {
		if (!selected || saving) return
		setSaving(true)
		try {
			await onPick(selected.url)
			setChoice(undefined)
			onOpenChange(false)
		} catch (error) {
			toastManager.add({
				title: t('contacts.faceFailed'),
				description: errorMessage(error),
				type: 'error',
			})
		} finally {
			setSaving(false)
		}
	}

	return (
		<Drawer
			open={open}
			onOpenChange={(next) => {
				if (saving) return
				if (!next) setChoice(undefined)
				onOpenChange(next)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						{wearer
							? t('contacts.pickFaceFor', { name: wearer })
							: t('contacts.pickFace')}
					</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel>
					<AnimalGrid
						selected={selected}
						saving={saving}
						setChoice={setChoice}
					/>
				</DrawerPanel>
				<DrawerFooter>
					<Button
						size="lg"
						className="w-full rounded-full"
						disabled={!selected || selected.url === photo || saving}
						onClick={save}
					>
						{selected
							? t('contacts.face.useAnimal', { name: animalName(selected.id) })
							: t('contacts.face.use')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

type Animal = (typeof animals)[number]
export function AnimalGrid({
	selected,
	saving,
	setChoice,
}: {
	selected?: Animal
	saving?: boolean
	setChoice: (animal: Animal) => void
}) {
	const group = useId()
	const { t } = useTranslation()
	return (
		<fieldset
			disabled={saving}
			className="grid min-w-0 grid-cols-[repeat(auto-fit,minmax(3rem,1fr))] gap-2 py-2"
		>
			<legend className="sr-only">{t('contacts.animals')}</legend>
			{animals.map((animal) => (
				<label
					key={animal.id}
					className="relative grid aspect-square cursor-pointer place-items-center rounded-full hover:bg-muted has-checked:bg-accent has-checked:ring-2 has-checked:ring-primary has-focus-visible:outline-2 has-focus-visible:outline-ring has-focus-visible:outline-offset-4"
				>
					<input
						type="radio"
						name={group}
						value={animal.id}
						aria-label={animalName(animal.id)}
						className="absolute inset-0 size-full cursor-pointer opacity-0"
						checked={selected === animal}
						onChange={() => setChoice(animal)}
					/>
					<img src={animal.url} alt="" className="size-[88%] object-contain" />
					{selected === animal && (
						<span className="pointer-events-none absolute right-0 bottom-0 grid size-4 place-items-center rounded-full bg-primary text-primary-foreground">
							<CheckIcon aria-hidden weight="bold" className="size-3" />
						</span>
					)}
				</label>
			))}
		</fieldset>
	)
}
