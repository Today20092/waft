import { useId, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { errorMessage } from '@/core'
import { useTranslation } from '@/i18n'

/** The person's own relays: see them, add one, take one out. */
export function RelayList({
	relays,
	onChange,
}: {
	relays: string[]
	/** Saves the whole list; throws to show why it was refused. */
	onChange: (relays: string[]) => Promise<unknown>
}) {
	const { t } = useTranslation()
	const [value, setValue] = useState('')
	const [busy, setBusy] = useState(false)
	const [error, setError] = useState('')
	const noteId = useId()
	const list = useRef<HTMLUListElement>(null)

	const save = async (next: string[]) => {
		setBusy(true)
		setError('')
		try {
			await onChange(next)
			return true
		} catch (e) {
			setError(errorMessage(e))
			return false
		} finally {
			setBusy(false)
		}
	}

	return (
		<div className="flex flex-col gap-3 px-4 pt-1 pb-4">
			<p className="text-muted-foreground text-xs">{t('relays.hint')}</p>
			<ul
				ref={list}
				tabIndex={-1}
				aria-label={t('relays.list')}
				className="m-0 flex list-none flex-col divide-y divide-border/60 p-0 outline-none empty:hidden"
			>
				{relays.map((url) => (
					<li
						key={url}
						className="flex items-center justify-between gap-3 py-2"
					>
						<span
							className="wrap-anywhere min-w-0 font-medium text-sm"
							translate="no"
						>
							{url.replace(/\/$/, '')}
						</span>
						<Button
							size="sm"
							variant="outline"
							className="shrink-0 rounded-full"
							disabled={busy}
							aria-label={t('relays.removeLabel', { url })}
							onClick={() =>
								// Its button goes with it, so the keyboard stays in the list.
								void save(relays.filter((r) => r !== url)).then(() =>
									list.current?.focus()
								)
							}
						>
							{t('relays.remove')}
						</Button>
					</li>
				))}
			</ul>
			<form
				noValidate
				className="flex flex-col gap-2"
				onSubmit={(e) => {
					e.preventDefault()
					if (busy) return
					void save([...relays, value]).then((saved) => {
						if (saved) setValue((current) => (current === value ? '' : current))
					})
				}}
			>
				<label className="font-medium text-sm" htmlFor={`${noteId}-url`}>
					{t('relays.address')}
				</label>
				<div className="flex gap-2">
					<Input
						id={`${noteId}-url`}
						className="rounded-full"
						type="url"
						inputMode="url"
						value={value}
						placeholder="https://relay.example.org"
						aria-invalid={!!error || undefined}
						aria-describedby={error ? noteId : undefined}
						autoCapitalize="none"
						autoCorrect="off"
						autoComplete="off"
						spellCheck={false}
						enterKeyHint="done"
						translate="no"
						onValueChange={(next) => {
							setValue(next)
							setError('')
						}}
					/>
					<Button type="submit" variant="secondary" className="rounded-full">
						{t('relays.add')}
					</Button>
				</div>
				<p
					id={noteId}
					role="alert"
					className="m-0 text-destructive-foreground text-sm empty:hidden"
				>
					{error}
				</p>
			</form>
		</div>
	)
}
