import { XIcon } from '@phosphor-icons/react'
import { useEffect, useId, useRef, useState } from 'react'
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
import { toastManager } from '@/components/ui/toast'
import { useTranslation } from '@/i18n'
import { readClipboard } from '@/lib/invite'

/**
 * Text or a link to send (#142). Opens empty (#402): the clipboard is read only
 * when Paste is tapped, so nothing copied shows up or goes unasked.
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
	const [nothingCopied, setNothingCopied] = useState(false)
	const id = useId()
	// By id: Textarea's ref doesn't reach the element through Base UI's Field.Control.
	const box = () => document.getElementById(id) as HTMLTextAreaElement | null
	const cleared = useRef<string | null>(null)
	// Undo after new text would throw that text away, so new text retires the toast.
	const retireUndo = () => {
		if (cleared.current) toastManager.close(cleared.current)
		cleared.current = null
	}
	const edit = (value: string) => {
		retireUndo()
		setNothingCopied(false)
		setText(value)
	}
	// biome-ignore lint/correctness/useExhaustiveDependencies: reset on each open only
	useEffect(() => {
		retireUndo()
		setText('')
		setNothingCopied(false)
	}, [open])
	const paste = async () => {
		const copied = await readClipboard()
		const el = box()
		if (!copied || !el) return setNothingCopied(true)
		el.focus()
		el.setRangeText(copied, el.selectionStart, el.selectionEnd, 'end')
		edit(el.value)
	}
	const clear = () => {
		const before = text
		edit('')
		box()?.focus()
		const toast = toastManager.add({
			title: t('sendScreen.textCleared'),
			actionProps: {
				children: t('sendScreen.undoClear'),
				onClick: () => {
					if (cleared.current !== toast) return
					retireUndo()
					setText(before)
					box()?.focus()
				},
			},
		})
		cleared.current = toast
	}
	const empty = !text.trim()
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
					<div className="relative">
						<Textarea
							id={id}
							aria-describedby={`${id}-hint`}
							value={text}
							onChange={(e) => edit(e.target.value)}
							className="max-h-60 overflow-auto [&_textarea]:pe-10"
							autoFocus
						/>
						{text && (
							<Button
								size="icon-sm"
								variant="ghost"
								className="absolute end-1 top-1"
								aria-label={t('sendScreen.textClear')}
								onClick={clear}
							>
								<XIcon />
							</Button>
						)}
					</div>
					<p
						role="status"
						className="not-empty:mt-2 text-muted-foreground text-sm"
					>
						{nothingCopied && t('sendScreen.textNothingCopied')}
					</p>
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						variant={empty ? 'secondary' : 'default'}
						disabled={empty}
						onClick={() => {
							onAdd(text)
							onOpenChange(false)
						}}
					>
						{t('sendScreen.textAdd')}
					</Button>
					<Button
						size="lg"
						variant={empty ? 'default' : 'secondary'}
						onClick={paste}
					>
						{t('sendScreen.textPaste')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
