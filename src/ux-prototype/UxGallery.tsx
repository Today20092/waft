import { useEffect, useState } from 'react'
import { createPortal } from 'react-dom'
import { useSearchParams } from 'react-router-dom'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { flows } from './flows'

type View = 'phone' | 'desktop' | 'both'

/**
 * Dev-only: every flow and state. ?flow=<id> picks a flow, ?view=phone|desktop|both picks frames.
 * On a phone it defaults to phone frames at full width, one flow at a time.
 */
export default function UxGallery() {
	const [params, setParams] = useSearchParams()
	const [dark, setDark] = useState(false)
	const narrow = window.innerWidth < 1100
	const flowId = params.get('flow') ?? (narrow ? flows[0].id : 'all')
	const view = (params.get('view') as View) ?? (narrow ? 'phone' : 'both')
	const shown = flowId === 'all' ? flows : flows.filter((f) => f.id === flowId)
	const set = (k: string, v: string) => {
		const next = new URLSearchParams(params)
		next.set(k, v)
		setParams(next)
		window.scrollTo(0, 0)
	}

	// The gallery owns the theme while open; restore the app's on leave.
	useEffect(() => {
		const root = document.documentElement
		const was = root.dataset.theme
		root.dataset.theme = dark ? 'dark' : 'light'
		return () => {
			if (was) root.dataset.theme = was
			else delete root.dataset.theme
		}
	}, [dark])

	// Portal: the web shell's transformed frame would otherwise trap this overlay.
	return createPortal(
		<div className="fixed inset-0 z-50 overflow-auto bg-muted text-foreground">
			<header className="sticky top-0 z-10 flex flex-wrap items-center gap-2 border-b bg-background/95 px-3 py-2 backdrop-blur">
				<span className="mr-auto font-semibold">UX prototype</span>
				<select
					aria-label="Flow"
					value={flowId}
					onChange={(e) => set('flow', e.target.value)}
					className="order-last h-9 w-full rounded-md border bg-background px-2 text-sm sm:order-none sm:w-auto"
				>
					{!narrow && <option value="all">All flows</option>}
					{flows.map((f) => (
						<option key={f.id} value={f.id}>
							{f.title}
						</option>
					))}
				</select>
				<div className="flex gap-1">
					{(['phone', 'desktop', 'both'] as const).map((v) => (
						<Button
							key={v}
							size="xs"
							variant={view === v ? 'secondary' : 'ghost'}
							onClick={() => set('view', v)}
						>
							{v[0].toUpperCase() + v.slice(1)}
						</Button>
					))}
					<Button
						size="xs"
						variant="outline"
						onClick={() => setDark((d) => !d)}
					>
						{dark ? 'Light' : 'Dark'}
					</Button>
				</div>
			</header>
			<div className="flex flex-col gap-12 p-3 md:p-8">
				{shown.map((f) => (
					<section key={f.id} id={f.id} className="flex flex-col gap-5">
						<div className="max-w-5xl">
							<h2 className="font-bold text-2xl">{f.title}</h2>
							<p className="text-muted-foreground">“{f.quote}”</p>
						</div>
						<details className="max-w-5xl rounded-xl border bg-background p-3 text-sm">
							<summary className="cursor-pointer font-medium">
								Decisions, tap counts, gaps
							</summary>
							<ol className="mt-3 flex flex-col gap-3">
								{f.decisions.map(([k, a, r], i) => (
									<li key={k}>
										<div className="font-medium">
											{i + 1}. {a}
										</div>
										<div className="text-muted-foreground">Know: {k}</div>
										<div className="text-muted-foreground">Recovery: {r}</div>
									</li>
								))}
							</ol>
							<dl className="mt-3 grid gap-1 border-t pt-3">
								<div>
									<dt className="inline font-medium">Today: </dt>
									<dd className="inline">{f.counts.today}</dd>
								</div>
								<div>
									<dt className="inline font-medium">Proposed: </dt>
									<dd className="inline">{f.counts.proposed}</dd>
								</div>
								<div>
									<dt className="inline font-medium">Not verified: </dt>
									<dd className="inline">{f.gaps.join(' · ')}</dd>
								</div>
							</dl>
						</details>
						<div className="flex flex-col gap-10">
							{f.states.map((s) => (
								<figure
									key={s.id}
									id={`${f.id}-${s.id}`}
									className="flex flex-col gap-2"
								>
									<figcaption className="font-semibold">{s.label}</figcaption>
									<div className="flex flex-wrap items-start gap-6">
										{view !== 'desktop' && (
											<div
												data-frame="phone"
												className={cn(
													'h-[min(844px,85svh)] w-[390px] max-w-full overflow-hidden border shadow-sm',
													narrow ? 'rounded-2xl' : 'rounded-[2rem]'
												)}
											>
												{s.screen}
											</div>
										)}
										{view !== 'phone' && (
											<div
												data-frame="desktop"
												className="h-[640px] w-[1024px] max-w-full overflow-hidden rounded-xl border shadow-sm"
											>
												{s.screen}
											</div>
										)}
									</div>
								</figure>
							))}
						</div>
					</section>
				))}
			</div>
		</div>,
		document.body
	)
}
