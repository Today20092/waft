import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { useTranslation } from '@/i18n'

/** Asks before an action that can't be undone, such as blocking or removing a contact. */
export function ConfirmSheet({
	open,
	onOpenChange,
	title,
	body,
	action,
	dismiss,
	onConfirm,
	children,
}: {
	open: boolean
	onOpenChange: (open: boolean) => void
	title: string
	body: string
	action: string
	/** The button that backs out; "Cancel" unless that's the action being confirmed. */
	dismiss?: string
	onConfirm: () => void
	/** A picture of what it does, under the text. */
	children?: React.ReactNode
}) {
	const { t } = useTranslation()
	return (
		<Drawer open={open} onOpenChange={onOpenChange}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{title}</DrawerTitle>
					<DrawerDescription>{body}</DrawerDescription>
				</DrawerHeader>
				{children}
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						variant="destructive"
						onClick={() => {
							onOpenChange(false)
							onConfirm()
						}}
					>
						{action}
					</Button>
					<Button
						size="lg"
						variant="secondary"
						onClick={() => onOpenChange(false)}
					>
						{dismiss ?? t('cancel')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
