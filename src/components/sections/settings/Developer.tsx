import { useEffect, useId, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { errorMessage, useClient } from '@/core'

/**
 * Waft Dev's own settings (docs/android.md): the feed it updates from. Its words
 * are here, not in en.json, so no other build carries them.
 */
export function Developer() {
	const client = useClient()
	const id = useId()
	const [url, setUrl] = useState('')
	const [busy, setBusy] = useState(false)
	const [note, setNote] = useState<{ error: boolean; text: string } | null>(
		null
	)

	useEffect(() => {
		let current = true
		client.testFeed().then(
			(saved) => current && setUrl((typed) => typed || (saved ?? '')),
			(e) => current && setNote({ error: true, text: errorMessage(e) })
		)
		return () => {
			current = false
		}
	}, [client])

	const save = async () => {
		setBusy(true)
		setNote(null)
		try {
			await client.setTestFeed(url)
			setNote({
				error: false,
				text: url.trim()
					? 'Saved. About Waft shows what the feed offers.'
					: 'Removed. Waft Dev no longer looks for updates.',
			})
		} catch (e) {
			setNote({ error: true, text: errorMessage(e) })
		} finally {
			setBusy(false)
		}
	}

	return (
		<form
			className="flex flex-col gap-2 rounded-3xl bg-muted/60 px-4 py-3.5"
			onSubmit={(e) => {
				e.preventDefault()
				void save()
			}}
		>
			<label htmlFor={id} className="font-medium text-sm">
				Test update feed
			</label>
			<div className="flex gap-2">
				<Input
					id={id}
					inputMode="url"
					value={url}
					readOnly={busy}
					onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
						setUrl(e.target.value)
					}
					placeholder="http://192.168.1.5:8000/latest.json"
					aria-describedby={`${id}-note`}
					aria-invalid={note?.error || undefined}
					autoCapitalize="none"
					autoCorrect="off"
					autoComplete="off"
					spellCheck={false}
					enterKeyHint="done"
				/>
				<Button type="submit" loading={busy}>
					Save
				</Button>
			</div>
			<p
				id={`${id}-note`}
				role="status"
				className={
					note?.error
						? 'min-h-8 text-destructive-foreground text-xs'
						: 'min-h-8 text-muted-foreground text-xs'
				}
			>
				{note?.text ??
					'The address of a latest.json. Waft Dev updates only from here. Empty turns updates off.'}
			</p>
		</form>
	)
}
