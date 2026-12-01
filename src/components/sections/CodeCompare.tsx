/** A short code shown on both devices to compare, not to type. A dashed code (ABCD-EFGH) shows one box per group; digits (123 456) one box each. */
export function CodeCompare({ code, hint }: { code: string; hint: string }) {
	const dashed = code.includes('-')
	const characters = code.replace(/[-\s]/g, '').split('')
	return (
		<section className="flex flex-col items-center gap-3 py-2 text-center">
			<div
				role="img"
				aria-label={`Code ${characters.join(' ')}`}
				className="flex gap-1.5 font-semibold text-3xl tabular-nums"
			>
				{(dashed ? code.split('-') : characters).map((d, i) => (
					<span
						// biome-ignore lint/suspicious/noArrayIndexKey: digits repeat; position is the identity
						key={i}
						className={`grid h-14 min-w-9 place-items-center rounded-2xl bg-muted px-2 sm:min-w-11 ${i === 3 && !dashed ? 'ml-3' : ''}`}
					>
						{d}
					</span>
				))}
			</div>
			<p className="max-w-xs text-muted-foreground text-sm">{hint}</p>
		</section>
	)
}
