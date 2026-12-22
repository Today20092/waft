import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useEffect,
	useId,
	useRef,
	useState,
} from 'react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Input } from '@/components/ui/input'
import { Radio, RadioGroup } from '@/components/ui/radio-group'
import { Textarea } from '@/components/ui/textarea'
import { type CoreError, type Method, useClient } from '@/core'
import { type MessageKey, useTranslation } from '@/i18n'
import {
	describeDevice,
	EMAIL,
	type FeedbackResult,
	PRIVACY_URL,
	sendFeedback,
	TURNSTILE_SITE_KEY,
} from '@/lib/feedback'
import { IS_WEB } from '@/lib/platform'
import { loadTurnstile } from '@/lib/turnstile'
import { version } from '../../../package.json'

type Kind = 'bug' | 'idea' | 'other'

type FeedbackPrefill = {
	kind?: Kind
	message?: string
	/** The `CoreError` kind being reported, added to the diagnostics. */
	errorKind?: string
}

/** One thing attached to a report: `text` is shown, `value` is sent under `key`. */
type DiagnosticItem = {
	key: string
	label: string
	text: string
	value: string
}

const KINDS = [
	['bug', 'feedback.kindBug'],
	['idea', 'feedback.kindIdea'],
	['other', 'feedback.kindOther'],
] as const satisfies readonly (readonly [Kind, MessageKey])[]

const METHODS: Record<Method, MessageKey> = {
	direct: 'feedback.methodDirect',
	relay: 'feedback.methodRelay',
	localSend: 'feedback.methodLocalSend',
	wormhole: 'feedback.methodWormhole',
}

/**
 * What a report may carry: the app version, the device, how recent transfers
 * connected and recent error codes. Never names, keys or addresses.
 */
function useDiagnostics(active: boolean, errorKind?: string): DiagnosticItem[] {
	const { t } = useTranslation()
	const client = useClient()
	const [items, setItems] = useState<DiagnosticItem[]>([])

	useEffect(() => {
		if (!active) return
		let current = true
		void Promise.all([
			client.diagnostics().catch(() => null),
			describeDevice(),
		]).then(([found, device]) => {
			if (!current) return
			const methods = found?.recentMethods ?? []
			const errors = found?.recentErrors ?? []
			const list: DiagnosticItem[] = [
				{
					key: 'appVersion',
					label: t('feedback.diagVersion'),
					text: version,
					value: version,
				},
				{
					key: 'platform',
					label: t('feedback.diagDevice'),
					text: device,
					value: device,
				},
			]
			if (methods.length)
				list.push({
					key: 'recentMethods',
					label: t('feedback.diagMethods'),
					text: methods.map((m) => t(METHODS[m])).join(', '),
					value: methods.join(', '),
				})
			if (errors.length || found?.historyNotSaved) {
				const codes = errors.map((e) => `${e.kind} (${e.method})`)
				list.push({
					key: 'recentErrors',
					label: t('feedback.diagErrors'),
					text: found?.historyNotSaved
						? [t('feedback.historyNotSaved'), ...codes].join(', ')
						: codes.join(', '),
					value: found?.historyNotSaved
						? ['historyNotSaved', ...codes].join(', ')
						: codes.join(', '),
				})
			}
			if (errorKind)
				list.push({
					key: 'reportedError',
					label: t('feedback.diagReported'),
					text: errorKind,
					value: errorKind,
				})
			setItems(list)
		})
		return () => {
			current = false
		}
	}, [active, client, errorKind, t])

	return items
}

const asDiagnostics = (items: DiagnosticItem[]) =>
	Object.fromEntries(items.map((item) => [item.key, item.value]))

const FeedbackContext = createContext<(prefill?: FeedbackPrefill) => void>(
	() => {}
)

/** Opens the feedback sheet, optionally prefilled (a failed transfer's "Report this"). */
export const useFeedback = () => useContext(FeedbackContext)

/** Mounts the one feedback sheet and lets any screen open it. */
export function FeedbackProvider({ children }: { children: ReactNode }) {
	const [prefill, setPrefill] = useState<FeedbackPrefill | null>(null)
	// A new key per opening starts the form fresh.
	const [opening, setOpening] = useState(0)
	const open = useCallback((next: FeedbackPrefill = {}) => {
		setPrefill(next)
		setOpening((n) => n + 1)
	}, [])
	return (
		<FeedbackContext.Provider value={open}>
			{children}
			<Drawer
				open={prefill != null}
				onOpenChange={(isOpen) => {
					if (!isOpen) setPrefill(null)
				}}
			>
				<DrawerPopup showBar>
					{prefill && (
						<FeedbackForm
							key={opening}
							prefill={prefill}
							onClose={() => setPrefill(null)}
						/>
					)}
				</DrawerPopup>
			</Drawer>
		</FeedbackContext.Provider>
	)
}

type Status = 'idle' | 'sending' | FeedbackResult

/** The form inside the sheet: kind, message, optional email, removable diagnostics. */
function FeedbackForm({
	prefill,
	onClose,
}: {
	prefill: FeedbackPrefill
	onClose: () => void
}) {
	const { t } = useTranslation()
	const id = useId()
	const [kind, setKind] = useState<Kind>(prefill.kind ?? 'bug')
	const [message, setMessage] = useState(prefill.message ?? '')
	const [email, setEmail] = useState('')
	const [removed, setRemoved] = useState<Set<string>>(new Set())
	const [token, setToken] = useState<string>()
	const [status, setStatus] = useState<Status>('idle')
	// A Turnstile token works once: each failed send remounts the widget for a new one.
	const [attempt, setAttempt] = useState(0)
	const items = useDiagnostics(true, prefill.errorKind)

	const sending = status === 'sending'
	const canSend =
		message.trim().length > 0 && !sending && (!IS_WEB || token != null)

	const submit = async (event: React.FormEvent) => {
		event.preventDefault()
		if (!canSend) return
		if (email.trim() && !EMAIL.test(email.trim())) return setStatus('badEmail')
		setStatus('sending')
		const result = await sendFeedback({
			kind,
			source: IS_WEB ? 'web' : 'app',
			message: message.trim(),
			email: email.trim() || undefined,
			diagnostics: asDiagnostics(items.filter((i) => !removed.has(i.key))),
			turnstile: token,
		})
		setStatus(result)
		if (result !== 'sent' && IS_WEB) {
			setToken(undefined)
			setAttempt((n) => n + 1)
		}
	}

	if (status === 'sent')
		return (
			<>
				<DrawerHeader>
					<DrawerTitle>{t('feedback.sentTitle')}</DrawerTitle>
					<DrawerDescription>{t('feedback.sentBody')}</DrawerDescription>
				</DrawerHeader>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" onClick={onClose}>
						{t('feedback.done')}
					</Button>
				</DrawerFooter>
			</>
		)

	return (
		<>
			<DrawerHeader>
				<DrawerTitle>{t('feedback.title')}</DrawerTitle>
				<DrawerDescription>{t('feedback.description')}</DrawerDescription>
			</DrawerHeader>
			<DrawerPanel>
				<form
					id={`${id}-form`}
					onSubmit={(e) => void submit(e)}
					className="flex flex-col gap-5"
				>
					<div className="flex flex-col gap-2">
						<span id={`${id}-kind`} className="font-medium text-sm">
							{t('feedback.kindLabel')}
						</span>
						<RadioGroup
							value={kind}
							onValueChange={(value) => setKind(value as Kind)}
							aria-labelledby={`${id}-kind`}
							className="flex flex-wrap gap-2"
						>
							{KINDS.map(([value, label]) => (
								// biome-ignore lint/a11y/noLabelWithoutControl: Radio renders the control inside
								<label
									key={value}
									className="flex min-h-11 cursor-pointer items-center gap-2 rounded-full bg-muted/60 px-4 text-sm has-data-checked:font-medium has-data-checked:ring-2 has-data-checked:ring-primary has-focus-visible:outline-2 has-focus-visible:outline-ring"
								>
									<Radio value={value} />
									{t(label)}
								</label>
							))}
						</RadioGroup>
					</div>

					<div className="flex flex-col gap-1.5">
						<label htmlFor={`${id}-message`} className="font-medium text-sm">
							{t('feedback.messageLabel')}
						</label>
						<Textarea
							id={`${id}-message`}
							name="message"
							required
							maxLength={5000}
							rows={4}
							value={message}
							onChange={(e) => setMessage(e.target.value)}
						/>
					</div>

					<div className="flex flex-col gap-1.5">
						<label htmlFor={`${id}-email`} className="font-medium text-sm">
							{t('feedback.emailLabel')}
						</label>
						<Input
							id={`${id}-email`}
							name="email"
							type="email"
							autoComplete="email"
							autoCapitalize="none"
							spellCheck={false}
							pattern={EMAIL.source.slice(1, -1)}
							aria-invalid={status === 'badEmail' || undefined}
							aria-describedby={`${id}-email-hint`}
							value={email}
							onChange={(e) => setEmail(e.target.value)}
						/>
						<span
							id={`${id}-email-hint`}
							className="text-muted-foreground text-xs"
						>
							{t('feedback.emailHint')}
						</span>
					</div>

					{items.length > 0 && (
						<fieldset className="flex flex-col gap-2">
							<legend className="mb-1 font-medium text-sm">
								{t('feedback.diagnostics')}
							</legend>
							<p className="text-muted-foreground text-xs">
								{t('feedback.diagnosticsHint')}
							</p>
							<ul className="divide-y divide-border/60 rounded-3xl bg-muted/60">
								{items.map((item) => (
									<li key={item.key}>
										{/* biome-ignore lint/a11y/noLabelWithoutControl: Checkbox renders the control inside */}
										<label className="flex min-h-11 cursor-pointer items-start gap-3 px-4 py-3 text-sm">
											<Checkbox
												className="mt-0.5"
												checked={!removed.has(item.key)}
												onCheckedChange={(on) =>
													setRemoved((before) => {
														const next = new Set(before)
														if (on) next.delete(item.key)
														else next.add(item.key)
														return next
													})
												}
											/>
											<span className="min-w-0">
												<span className="block font-medium">{item.label}</span>
												<span className="wrap-anywhere block text-muted-foreground">
													{item.text}
												</span>
											</span>
										</label>
									</li>
								))}
							</ul>
						</fieldset>
					)}

					<p className="text-muted-foreground text-xs">
						{t('feedback.privacy')}{' '}
						<a
							href={PRIVACY_URL}
							target="_blank"
							rel="noopener noreferrer"
							className="underline underline-offset-4 hover:text-foreground"
						>
							{t('feedback.privacyLink')}
						</a>
					</p>

					{IS_WEB && <TurnstileWidget key={attempt} onToken={setToken} />}

					<p
						role="status"
						className="text-destructive-foreground text-sm empty:hidden"
					>
						{status === 'slowDown'
							? t('feedback.slowDown')
							: status === 'badEmail'
								? t('feedback.badEmail')
								: status === 'failed'
									? t('feedback.failed')
									: ''}
					</p>
				</form>
			</DrawerPanel>
			<DrawerFooter className="flex-row *:flex-1 *:rounded-full">
				<Button size="lg" variant="secondary" onClick={onClose}>
					{t('cancel')}
				</Button>
				<Button size="lg" type="submit" form={`${id}-form`} disabled={!canSend}>
					{t(sending ? 'feedback.sending' : 'feedback.send')}
				</Button>
			</DrawerFooter>
		</>
	)
}

/** The Turnstile check the API asks of browser reports. */
function TurnstileWidget({
	onToken,
}: {
	onToken: (token: string | undefined) => void
}) {
	const { t } = useTranslation()
	const box = useRef<HTMLDivElement>(null)
	const [broken, setBroken] = useState(false)

	useEffect(() => {
		let widget: string | undefined
		let api: Awaited<ReturnType<typeof loadTurnstile>> | undefined
		let current = true
		loadTurnstile().then(
			(loaded) => {
				if (!current || !box.current) return
				api = loaded
				widget = loaded.render(box.current, {
					sitekey: TURNSTILE_SITE_KEY,
					callback: onToken,
					'expired-callback': () => onToken(undefined),
					'error-callback': () => setBroken(true),
				})
			},
			() => current && setBroken(true)
		)
		return () => {
			current = false
			if (api && widget) api.remove(widget)
		}
	}, [onToken])

	return (
		<div>
			{/* The widget's own height, held while it loads. */}
			<div ref={box} className={broken ? undefined : 'min-h-[65px]'} />
			{broken && (
				<p className="text-destructive-foreground text-sm">
					{t('feedback.checkFailed')}
				</p>
			)}
		</div>
	)
}

/**
 * "Report this" on a failed transfer: opens the sheet with a fixed sentence and
 * the error's kind as a removable diagnostic. Never the reason text, which can
 * quote file names. `onOpen` closes a drawer it sits in first, so the sheet
 * never stacks on another modal.
 */
export function ReportThis({
	what,
	error,
	onOpen,
}: {
	what: 'send' | 'receive'
	error: CoreError | string
	onOpen?: () => void
}) {
	const { t } = useTranslation()
	const open = useFeedback()
	return (
		<Button
			variant="ghost"
			size="sm"
			className="rounded-full"
			onClick={() => {
				onOpen?.()
				open({
					kind: 'bug',
					message: t(
						what === 'send' ? 'feedback.sendFailed' : 'feedback.receiveFailed'
					),
					errorKind: typeof error === 'string' ? undefined : error.kind,
				})
			}}
		>
			{t('feedback.reportThis')}
		</Button>
	)
}
