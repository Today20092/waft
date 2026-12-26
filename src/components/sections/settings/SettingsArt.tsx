import {
	CheckIcon,
	DownloadSimpleIcon,
	EyeSlashIcon,
	UserCheckIcon,
	UsersThreeIcon,
} from '@phosphor-icons/react'
import type { Discoverability } from '@/core'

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
		transform: 'translate(39 74) scale(.88)',
		contact: false,
		skin: tint(peach, 66),
		shirt: tint(
			'color-mix(in oklab, var(--warning) 35%, var(--destructive))',
			66
		),
		hair: 'M-12 7Q-16-16 0-15Q16-15 12 9L8 9L8-1Q4-1-2-8Q-4-2-9 0L-8 7Z',
	},
	{
		transform: 'translate(91 27) scale(1.1)',
		contact: true,
		skin: tint(peach, 86),
		shirt: mint,
		hair: 'M-11 0Q-14-11-6-13Q-2-18 4-13Q14-14 10 1L6-7Q3-2-8-3L-10 2Z',
	},
	{
		transform: 'translate(233 88) scale(1.09)',
		contact: true,
		skin: shade(peach, 55),
		shirt: tint(violet, 60),
		hair: 'M-11 1Q-18-3-13-9Q-15-15-8-15Q-3-21 2-16Q9-18 11-12Q18-9 11 0L7-5Q0-3-7-7Z',
	},
	{
		transform: 'translate(283 41) scale(.87)',
		contact: false,
		skin: shade(peach, 78),
		shirt:
			'color-mix(in oklab, var(--brand-mint) 54%, var(--brand-periwinkle))',
		hair: 'M-10 0Q-13-14-2-13Q3-17 11-10L10-2Q8-8 3-8L-6-6Z',
	},
]

export function AudienceArt({ value }: { value: Discoverability }) {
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
			{portraits.map(({ transform, contact, shirt, skin, hair }) => (
				<g
					key={transform}
					transform={transform}
					opacity={
						value === 'everyone' || (value === 'contactsOnly' && contact)
							? 1
							: 0.15
					}
				>
					<circle
						r="21"
						fill={shade(violet, 32)}
						stroke={tint(shade(violet, 40), 85)}
					/>
					<path d="M-15 14Q0-3 15 14A20.5 20.5 0 0 1-15 14" fill={shirt} />
					<rect x="-4" y="3" width="8" height="9" rx="4" fill={skin} />
					<ellipse cy="-1" rx="10" ry="10.5" fill={skin} />
					<path fill={ink} d={hair} />
					<path
						d="M-4 0v.6M4 0v.6M-2 4Q0 5.5 2 4"
						fill="none"
						stroke={ink}
						strokeWidth="1.5"
						strokeLinecap="round"
					/>
				</g>
			))}
			<g transform="rotate(7 160 58)">
				<rect
					x="133"
					y="11"
					width="54"
					height="94"
					rx="12"
					fill={tint(violet, 80)}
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
			<g transform="rotate(-7 46 35)">
				<path
					d="M12 18Q12 12 18 12H38L45 19H76Q82 19 82 25V56H12Z"
					fill={tint(shade(violet, 80), 82)}
				/>
				<rect
					x="29"
					y="10"
					width="43"
					height="39"
					rx="4"
					fill={tint(violet, 56)}
					transform="rotate(13 50 30)"
				/>
				<rect
					x="23"
					y="16"
					width="45"
					height="36"
					rx="4"
					fill={tint(violet, 17)}
				/>
				<path
					d="M31 22h20"
					stroke={tint(violet, 86)}
					strokeWidth="2.5"
					strokeLinecap="round"
				/>
				<path fill={mint} d="M10 28H86L82 56Q81 61 75 61H20Q14 61 13 56Z" />
				<DownloadSimpleIcon x={35} y={32} size={24} color={ink} />
			</g>
		</svg>
	)
}

export function BellArt({ off }: { off: boolean }) {
	return (
		<svg
			aria-hidden="true"
			focusable="false"
			className={tileArt}
			viewBox="0 0 100 68"
		>
			<g transform="rotate(12 45 32)">
				<circle cx="45" cy="52" r="9" fill={peach} />
				<path
					d="M42 13V9Q43 3 49 7V15"
					stroke={tint(gold, 46)}
					strokeWidth="4"
					fill="none"
				/>
				<path
					d="M26 29C26 5 64 5 64 29Q64 39 71 45Q76 53 66 53H24Q14 53 19 45Q26 39 26 29"
					fill={tint(gold, 81)}
				/>
				<path
					d="M33 32Q33 22 41 20"
					fill="none"
					stroke={tint(gold, 35)}
					strokeWidth="4"
					strokeLinecap="round"
				/>
				<path
					d="M18 17Q12 23 13 31M72 17Q78 23 77 31"
					stroke={tint(gold, 81)}
					strokeWidth="3"
					fill="none"
					strokeLinecap="round"
				/>
			</g>
			{off && (
				<path d="M20 9L72 62" stroke="var(--destructive)" strokeWidth="6" />
			)}
		</svg>
	)
}
