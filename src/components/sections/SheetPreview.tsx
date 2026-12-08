import type { ReactNode } from 'react'

/**
 * Prototype-only stand-in for ui/drawer: draws the bottom sheet inside the frame.
 * shortcut: the real Drawer portals over the whole page; swap to <Drawer> when building the route.
 */
export function SheetPreview({
	title,
	children,
	behind,
}: {
	title: string
	children: ReactNode
	behind?: ReactNode
}) {
	return (
		<div className="@container relative h-full overflow-hidden">
			<div aria-hidden className="pointer-events-none h-full">
				{behind}
			</div>
			<div className="absolute inset-0 bg-black/30" />
			<section
				aria-label={title}
				className="absolute inset-x-0 bottom-0 flex max-h-[85%] flex-col gap-4 rounded-t-3xl bg-background px-5 pt-3 pb-6 shadow-2xl @3xl:inset-x-auto @3xl:right-1/2 @3xl:bottom-1/2 @3xl:w-[440px] @3xl:translate-x-1/2 @3xl:translate-y-1/2 @3xl:rounded-3xl"
			>
				<span className="mx-auto h-1 w-10 rounded-full bg-muted-foreground/30 @3xl:hidden" />
				<h2 className="font-semibold text-lg">{title}</h2>
				{children}
			</section>
		</div>
	)
}
