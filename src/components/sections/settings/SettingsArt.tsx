import {
	CheckIcon,
	EyeSlashIcon,
	UserCheckIcon,
	UsersThreeIcon,
} from '@phosphor-icons/react'
import { lazy, Suspense, useId } from 'react'
import type { Discoverability } from '@/core'
import { Folder, SoftLight } from '../TransferArt'

const ink = 'var(--brand-ink)'
const mint = 'var(--brand-mint)'
const gold = 'var(--warning)'
const violet = 'var(--brand-periwinkle)'
const peach = 'color-mix(in oklab, var(--warning) 60%, var(--destructive))'

function tint(color: string, percent: number) {
	return `color-mix(in oklab, ${color} ${percent}%, var(--brand-paper))`
}

function shade(color: string, percent: number) {
	return `color-mix(in oklab, ${color} ${percent}%, var(--brand-ink))`
}

const portraits = [
	{
		transform: 'translate(39 74) scale(.91)',
		contact: false,
		animal: 'rabbit',
	},
	{
		transform: 'translate(91 27) scale(1.15)',
		contact: true,
		animal: 'red-panda',
	},
	{
		transform: 'translate(233 88) scale(1.12)',
		contact: true,
		animal: 'tiger',
	},
	{ transform: 'translate(283 41) scale(.93)', contact: false, animal: 'fox' },
]

const Portrait = lazy(async () => {
	const { animals } = await import('@/lib/animals')
	return {
		default: ({ animal }: { animal: string }) => (
			<image
				x="-24"
				y="-24"
				width="48"
				height="48"
				href={animals.find((a) => a.id === animal)?.url}
			/>
		),
	}
})

export function AudienceArt({ value }: { value: Discoverability }) {
	const id = useId()
	const Icon = {
		everyone: UsersThreeIcon,
		contactsOnly: UserCheckIcon,
		off: EyeSlashIcon,
	}[value]
	return (
		<svg
			aria-hidden="true"
			focusable="false"
			className="mx-auto mt-1 mb-3 block h-auto w-full max-w-[328px]"
			viewBox="0 0 320 116"
		>
			<g stroke="var(--primary)" fill="none">
				<ellipse opacity=".25" cx="160" cy="58" rx="83" ry="47" />
				<ellipse opacity=".24" cx="160" cy="58" rx="138" ry="41" />
				<path
					opacity=".7"
					strokeWidth="1.6"
					strokeDasharray="3 5"
					d="M35 73L160 58L282 44M89 27L160 58L236 89"
				/>
			</g>
			{portraits.map(({ transform, contact, animal }) => (
				<g
					key={transform}
					transform={transform}
					opacity={
						value === 'everyone' || (value === 'contactsOnly' && contact)
							? 1
							: 0.15
					}
				>
					<Suspense fallback={null}>
						<Portrait animal={animal} />
					</Suspense>
				</g>
			))}
			<g transform="rotate(7 160 58)">
				<SoftLight id={id} color={violet} />
				<rect
					x="133"
					y="11"
					width="54"
					height="94"
					rx="12"
					fill={`url(#${id})`}
					stroke={tint(violet, 34)}
					strokeWidth="2"
				/>
				<rect
					x="136"
					y="14"
					width="48"
					height="88"
					rx="10"
					fill={shade(violet, 16)}
				/>
				<path
					d="M151 19h18M154 97h12"
					stroke={tint(violet, 74)}
					strokeWidth="3"
					strokeLinecap="round"
				/>
				<circle cx="160" cy="57" r="19" fill={shade(violet, 40)} />
				<Icon x={146} y={43} size={28} color={tint(violet, 30)} />
			</g>
			<circle
				cx="187"
				cy="89"
				r="11"
				fill={mint}
				stroke={ink}
				strokeWidth="3"
			/>
			<CheckIcon x={181} y={83} size={12} color={ink} />
		</svg>
	)
}

const tileArt = '-ml-1 mb-1.5 block h-auto w-[94px] max-w-full shrink-0'

export function FolderArt() {
	return (
		<svg
			aria-hidden="true"
			focusable="false"
			className={tileArt}
			viewBox="0 0 100 68"
		>
			<g transform="translate(47 34) rotate(-7) scale(.72)">
				<Folder save />
			</g>
		</svg>
	)
}

export function BellArt({ off }: { off: boolean }) {
	const id = useId()
	return (
		<svg
			aria-hidden="true"
			focusable="false"
			className={tileArt}
			viewBox="0 0 100 68"
		>
			<g transform="rotate(12 45 32)">
				<SoftLight id={id} color={gold} />
				<SoftLight id={`${id}-clapper`} color={peach} />
				<circle
					cx="45"
					cy="11"
					r="5"
					stroke={gold}
					strokeWidth="4"
					fill="none"
				/>
				<ellipse cx="45" cy="50" rx="25" ry="5" fill={shade(peach, 65)} />
				<circle cx="45" cy="53" r="8" fill={`url(#${id}-clapper)`} />
				<path
					d="M26 30C26 4 64 4 64 30Q64 39 71 45Q76 53 66 53Q45 50 24 53Q14 53 19 45Q26 39 26 30"
					fill={`url(#${id})`}
				/>
				<path
					d="M33 30Q34 21 41 20M24 46Q41 43 66 46"
					fill="none"
					stroke={tint(gold, 15)}
					opacity=".65"
					strokeWidth="3"
					strokeLinecap="round"
				/>
				{!off && (
					<path
						d="M18 17Q12 23 13 31M72 17Q78 23 77 31"
						stroke={tint(gold, 81)}
						strokeWidth="3"
						fill="none"
						strokeLinecap="round"
					/>
				)}
			</g>
			{off && (
				<path d="M20 9L72 62" stroke="var(--destructive)" strokeWidth="6" />
			)}
		</svg>
	)
}
