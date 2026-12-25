import { MotionConfig } from 'motion/react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { ThemeSync } from '@/components/layouts/RootLayout'
import { MenuPanel } from '@/components/sections/MenuPanel'
import {
	CoreProvider,
	errorMessage,
	TransfersProvider,
	useClient,
	useContacts,
	useTransfers,
} from '@/core'
import { useWaitingSends } from '@/hooks/useActivity'
import { usePanelWindow } from '@/hooks/usePanelWindow'
import { spring } from '@/lib/motion'
import { type PanelPerson, panelPeople } from '@/lib/panel'

/** The Mac's menu bar panel: the one page of its own small window. */
export function PanelPage() {
	return (
		<CoreProvider>
			<TransfersProvider>
				<ThemeSync />
				<MotionConfig transition={spring.snappy} reducedMotion="user">
					<Panel />
				</MotionConfig>
			</TransfersProvider>
		</CoreProvider>
	)
}

function Panel() {
	const client = useClient()
	const contacts = useContacts().data
	const outbox = useWaitingSends()
	const transfers = useTransfers()
	const [query, setQuery] = useState('')
	const [problem, setProblem] = useState<{ to: string; text: string } | null>(
		null
	)
	const [preparing, setPreparing] = useState<string | null>(null)
	const content = useRef<HTMLDivElement>(null)

	const ask = async (
		to: string,
		action: Parameters<typeof client.panel>[0]
	) => {
		setProblem(null)
		setPreparing(to)
		try {
			const text = await client.panel(action)
			if (text) setProblem({ to, text })
		} catch (error) {
			setProblem({ to, text: errorMessage(error) })
		} finally {
			setPreparing(null)
		}
	}
	const { openedAt, dropping } = usePanelWindow(
		content,
		(to, paths) => void ask(to, { kind: 'sendPaths', to, paths })
	)
	// Each opening starts afresh.
	// biome-ignore lint/correctness/useExhaustiveDependencies: only a new opening resets
	useEffect(() => {
		setQuery('')
		setProblem(null)
	}, [openedAt])
	// Typing searches at once. Only when the window has the keyboard: WebKit
	// drops a focus given before.
	useEffect(() => {
		const focus = () => content.current?.querySelector('input')?.focus()
		window.addEventListener('focus', focus)
		return () => window.removeEventListener('focus', focus)
	}, [])
	useEffect(() => {
		const esc = (e: KeyboardEvent) => {
			if (e.key === 'Escape') void client.panel({ kind: 'close' })
		}
		window.addEventListener('keydown', esc)
		return () => window.removeEventListener('keydown', esc)
	}, [client])

	const people = useMemo(
		() =>
			panelPeople({
				contacts: contacts ?? [],
				transfers,
				outbox,
				query,
				since: openedAt,
			}),
		[contacts, transfers, outbox, query, openedAt]
	)
	const stop = ({ to, activity }: PanelPerson) => {
		if (!activity) return
		const stopped =
			activity.kind === 'waiting'
				? client.cancelOutbox(activity.entry.id)
				: client.cancelTransfer(activity.view.id)
		stopped.catch((error) =>
			setProblem({ to: to.id, text: errorMessage(error) })
		)
	}
	const open = (link: string | null) =>
		void client.panel({ kind: 'open', link })

	return (
		<div ref={content}>
			{/* Nothing to size the window by until the contacts are there. */}
			{contacts && (
				<MenuPanel
					people={people}
					anyone={contacts.some((c) => !c.blocked)}
					query={query}
					onQuery={setQuery}
					dropping={dropping}
					preparing={preparing}
					problem={problem}
					onFiles={({ to }) =>
						void ask(to.id, { kind: 'sendPicked', to: to.id })
					}
					onAnswer={(id) => open(`waft://prompt#offer:${id}`)}
					onClipboard={({ to }) =>
						void ask(to.id, { kind: 'sendClipboard', to: to.id })
					}
					onStop={stop}
					onSettings={() => open('waft://settings')}
					onAdd={() => open('waft://add')}
					onOpen={() => open(null)}
				/>
			)}
		</div>
	)
}
