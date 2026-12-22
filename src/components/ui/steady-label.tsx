import type { ReactNode } from 'react'

/**
 * A button label that keeps the width of the widest text it can show, so the
 * button and its neighbours stay put when the words change. The spare texts
 * are generated content: neither a screen reader nor a test finds them.
 */
export function SteadyLabel({
	reserve,
	children,
}: {
	/** Every text the label can become. */
	reserve: string[]
	children: ReactNode
}) {
	return (
		<span
			data-reserve={reserve.join('\n')}
			className="inline-flex flex-col items-center after:invisible after:h-0 after:overflow-hidden after:whitespace-pre after:content-[attr(data-reserve)]"
		>
			{children}
		</span>
	)
}
