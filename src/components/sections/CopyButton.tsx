import { CheckIcon, CopyIcon } from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { type ComponentProps, useEffect, useState } from 'react'
import { Button } from '@/components/ui/button'
import { SteadyLabel } from '@/components/ui/steady-label'
import { useTranslation } from '@/i18n'
import { spring } from '@/lib/motion'

/**
 * Copies `text` and says so on the button itself, where the person is looking,
 * instead of a toast elsewhere on screen.
 */
export function CopyButton({
	text,
	label,
	...button
}: {
	text: string
	label?: string
} & Pick<
	ComponentProps<typeof Button>,
	'size' | 'variant' | 'disabled' | 'className'
>) {
	const { t } = useTranslation()
	const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle')
	useEffect(() => {
		if (state === 'idle') return
		const timer = setTimeout(() => setState('idle'), 1800)
		return () => clearTimeout(timer)
	}, [state])
	const idle = label ?? t('shareLink.copy')
	const text_ = {
		idle,
		copied: t('contacts.add.copied'),
		failed: t('shareLink.notCopied'),
	}[state]
	return (
		<Button
			size="sm"
			variant="outline"
			{...button}
			onClick={() =>
				navigator.clipboard.writeText(text).then(
					() => setState('copied'),
					() => setState('failed')
				)
			}
		>
			{/* The em and en space stand for the icon and its gap. */}
			<SteadyLabel
				reserve={[idle, t('contacts.add.copied'), t('shareLink.notCopied')].map(
					(text) => `\u2003\u2002${text}`
				)}
			>
				<span className="inline-flex items-center gap-1.5">
					<AnimatePresence mode="popLayout" initial={false}>
						<motion.span
							key={state}
							initial={{ scale: 0.5, opacity: 0 }}
							animate={{ scale: 1, opacity: 1 }}
							exit={{ scale: 0.5, opacity: 0 }}
							transition={spring.bouncy}
							className="inline-flex"
						>
							{state === 'copied' ? <CheckIcon weight="bold" /> : <CopyIcon />}
						</motion.span>
					</AnimatePresence>
					<span aria-live="polite">{text_}</span>
				</span>
			</SteadyLabel>
		</Button>
	)
}
