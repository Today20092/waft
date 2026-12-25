import { ClipboardTextIcon, ScanIcon } from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { useEffect, useId, useRef, useState } from 'react'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { errorMessage } from '@/core'
import { useTranslation } from '@/i18n'
import { clipboardInvite, formatInvite, inviteKind } from '@/lib/invite'
import { CAN_SCAN } from '@/lib/scan'
import { cn } from '@/lib/utils'
import { ScanSheet } from './ScanSheet'

/** After this long, say what the other device needs to keep doing. */
const SLOW_MS = 6_000

type Note = { tone: 'muted' | 'error'; text: string; detail?: string }

/**
 * Where a pairing code or invite link goes in. Shapes a code as it's typed
 * (417-apple-river-stone), offers Paste while empty, fills in a copied code or link
 * when it shows or the app comes back, and says what's happening while it
 * pairs and what to do if it fails, right under the field. A phone starts
 * with one button, Scan their code; the field shows once they'd rather type.
 */
export function InviteField({
	onPair,
	exclude = [],
}: {
	/** Resolves once paired (or the request is sent); throws to show why not. */
	onPair: (value: string) => Promise<void>
	/** This device's own code and link: never offer them back from the clipboard. */
	exclude?: string[]
}) {
	const { t } = useTranslation()
	const noteId = useId()
	const [value, setValue] = useState('')
	const [busy, setBusy] = useState(false)
	const [slow, setSlow] = useState(false)
	const [note, setNote] = useState<Note | null>(null)
	const [scanning, setScanning] = useState(false)
	const [typing, setTyping] = useState(false)
	// The listeners below outlive renders; they read the latest through refs.
	const state = useRef({ value, busy, exclude })
	state.current = { value, busy, exclude }

	const pair = async (entered: string) => {
		if (!inviteKind(entered)) {
			setNote({ tone: 'error', text: t('contacts.add.codeIncomplete') })
			return
		}
		setBusy(true)
		setNote(null)
		const timer = setTimeout(() => setSlow(true), SLOW_MS)
		try {
			await onPair(entered)
			setValue('')
		} catch (error) {
			setNote({
				tone: 'error',
				text: errorMessage(error),
				detail:
					inviteKind(entered) === 'code'
						? t('contacts.add.tryNewCode')
						: undefined,
			})
		} finally {
			clearTimeout(timer)
			setBusy(false)
			setSlow(false)
		}
	}

	const paste = async () => {
		const found = await clipboardInvite(false)
		if (!found || state.current.exclude.includes(found)) {
			setNote({ tone: 'error', text: t('contacts.add.clipboardEmpty') })
			return
		}
		setValue(found)
		await pair(found)
	}

	// A code or link copied on this device (from a message, say) fills itself in.
	// biome-ignore lint/correctness/useExhaustiveDependencies: listeners read state through the ref
	useEffect(() => {
		let live = true
		const look = async () => {
			if (document.visibilityState !== 'visible') return
			if (state.current.value || state.current.busy) return
			const found = await clipboardInvite(true)
			if (!live || !found || state.current.exclude.includes(found)) return
			if (state.current.value) return
			setValue(found)
			setNote({ tone: 'muted', text: t('contacts.add.fromClipboard') })
		}
		void look()
		window.addEventListener('focus', look)
		document.addEventListener('visibilitychange', look)
		return () => {
			live = false
			window.removeEventListener('focus', look)
			document.removeEventListener('visibilitychange', look)
		}
	}, [])

	const kind = inviteKind(value)
	const typingCode = !!value && !value.includes('://') && !value.includes('#')
	const scanFirst = CAN_SCAN && !typing && !value && !busy

	return (
		<div className="flex flex-col gap-2">
			{scanFirst ? (
				<Button
					size="lg"
					className="rounded-full"
					onClick={() => setScanning(true)}
				>
					<ScanIcon aria-hidden />
					{t('contacts.scan.title')}
				</Button>
			) : (
				<form
					className="flex gap-2"
					onSubmit={(e) => {
						e.preventDefault()
						void pair(value)
					}}
				>
					<Input
						className={cn('rounded-full', typingCode && 'font-mono')}
						value={value}
						readOnly={busy}
						onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
							setValue(formatInvite(e.target.value))
							if (note?.tone === 'error') setNote(null)
						}}
						placeholder={t('contacts.add.pastePlaceholder')}
						aria-label={t('contacts.add.pastePlaceholder')}
						aria-describedby={note || busy ? noteId : undefined}
						aria-invalid={note?.tone === 'error' || undefined}
						autoCapitalize="none"
						autoCorrect="off"
						autoComplete="off"
						spellCheck={false}
						enterKeyHint="go"
						// They chose to type: the keyboard comes up without another tap.
						autoFocus={typing && !value}
						translate="no"
					/>
					{/* Empty: Paste is the likely next step. Filled: Add sends it. */}
					{value || busy ? (
						<Button
							type="submit"
							className="min-w-24 rounded-full"
							// The line below says what it's doing; the button keeps its size.
							loading={busy}
							disabled={!kind}
						>
							{t('contacts.add.join')}
						</Button>
					) : (
						<>
							{CAN_SCAN && (
								<Button
									type="button"
									variant="outline"
									size="icon"
									className="rounded-full"
									aria-label={t('contacts.scan.title')}
									onClick={() => setScanning(true)}
								>
									<ScanIcon />
								</Button>
							)}
							<Button
								type="button"
								variant="outline"
								className={cn('rounded-full', !CAN_SCAN && 'min-w-24')}
								onClick={() => void paste()}
							>
								<ClipboardTextIcon />
								{t('contacts.add.paste')}
							</Button>
						</>
					)}
				</form>
			)}
			{CAN_SCAN && (
				<ScanSheet
					open={scanning}
					onClose={() => setScanning(false)}
					onType={() => {
						setScanning(false)
						setTyping(true)
					}}
					onScan={(link) => {
						setScanning(false)
						setValue(link)
						void pair(link)
					}}
					exclude={exclude}
				/>
			)}
			<div
				id={noteId}
				aria-live="polite"
				className={cn('px-3 text-sm', !scanFirst && 'min-h-10')}
			>
				<AnimatePresence mode="wait" initial={false}>
					{busy ? (
						<motion.div
							key={slow ? 'slow' : 'busy'}
							initial={{ opacity: 0, y: 4 }}
							animate={{ opacity: 1, y: 0 }}
							exit={{ opacity: 0 }}
						>
							{slow ? (
								<p className="text-muted-foreground">
									{t('contacts.add.stillFinding')}
								</p>
							) : (
								<TextShimmer className="text-sm">
									{t('contacts.add.finding')}
								</TextShimmer>
							)}
						</motion.div>
					) : note ? (
						<motion.div
							key={note.text}
							initial={{ opacity: 0, y: 4 }}
							animate={{ opacity: 1, y: 0 }}
							exit={{ opacity: 0 }}
							className={
								note.tone === 'error'
									? 'text-destructive-foreground'
									: 'text-muted-foreground'
							}
						>
							<p>{note.text}</p>
							{note.detail && (
								<p className="text-muted-foreground">{note.detail}</p>
							)}
						</motion.div>
					) : null}
				</AnimatePresence>
			</div>
		</div>
	)
}
