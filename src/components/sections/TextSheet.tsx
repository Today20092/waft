import { useEffect, useId, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Textarea } from '@/components/ui/textarea'
import { useTranslation } from '@/i18n'
import { readClipboard } from '@/lib/invite'

/**
 * Text or a link to send (#142). Opens filled with what was copied, when the
 * clipboard can be read without asking, since that is usually what goes.
 */
export function TextSheet({
	open,
	onOpenChange,
	onAdd,
}: {
	open: boolean
	onOpenChange: (open: boolean) => void
	onAdd: (text: string) => void
}) {
	const { t } = useTranslation()
	const [text, setText] = useState('')
	const id = useId()
	useEffect(() => {
		if (!open) return
		setText('')
		// Only into an empty box: a slow read mustn't replace what was typed.
		void readClipboard(true).then(
			(copied) => copied && setText((typed) => typed || copied)
		)
	}, [open])
	const paste = () =>
		void readClipboard().then((copied) => copied && setText(copied))
	return (
		<Drawer open={open} onOpenChange={onOpenChange}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('sendScreen.textTitle')}</DrawerTitle>
					<DrawerDescription id={`${id}-hint`}>
						{t('sendScreen.textHint')}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel>
					<label htmlFor={id} className="sr-only">
						{t('sendScreen.textLabel')}
					</label>
					<Textarea
						id={id}
						aria-describedby={`${id}-hint`}
						value={text}
						onChange={(e) => setText(e.target.value)}
						className="max-h-60 overflow-auto"
						autoFocus
					/>
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						disabled={!text.trim()}
						onClick={() => {
							onAdd(text)
							onOpenChange(false)
						}}
					>
						{t('sendScreen.textAdd')}
					</Button>
					<Button size="lg" variant="secondary" onClick={paste}>
						{t('sendScreen.textPaste')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
