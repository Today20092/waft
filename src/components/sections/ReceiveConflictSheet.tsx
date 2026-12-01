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

const SHOWN = 3

/**
 * Asked before a receive writes over names that already exist. Keep both is
 * the first and default answer; dismissing the sheet keeps both too, so a file
 * is only replaced when the user taps Replace.
 */
// TODO(waft): mount from a receive-conflict event once Transfer exports files.
export function ReceiveConflictSheet({
	names,
	onResolve,
}: {
	names: string[]
	/** `true` replaces the existing files. */
	onResolve: (replace: boolean) => void
}) {
	const { t } = useTranslation()
	const resolveConflicts = onResolve
	const listed = names.slice(0, SHOWN).join('\n')
	const more = names.length - SHOWN

	return (
		<Drawer
			open={names.length > 0}
			onOpenChange={(open) => {
				if (!open && names.length) resolveConflicts(false)
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('receiveScreen.conflictTitle')}</DrawerTitle>
					<DrawerDescription className="whitespace-pre-line">
						{more > 0
							? `${listed}\n${t('receiver.conflictsMore', { count: more })}`
							: listed}
					</DrawerDescription>
				</DrawerHeader>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" onClick={() => resolveConflicts(false)}>
						{t('receiveScreen.keepBoth')}
					</Button>
					<Button
						size="lg"
						variant="destructive"
						onClick={() => resolveConflicts(true)}
					>
						{t('receiveScreen.replace')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
