import {
	ArrowRightIcon,
	DownloadSimpleIcon,
	ImageSquareIcon,
} from '@phosphor-icons/react'
import { useId } from 'react'

const violet = 'var(--brand-periwinkle)'
const ink = 'var(--brand-ink)'
const paper = 'var(--brand-paper)'
const mint = 'var(--brand-mint)'
const gold = 'color-mix(in oklab, var(--warning) 65%, var(--brand-paper))'

// The same soft light falls across the large illustrations and the picker.
export function SoftLight({ id, color }: { id: string; color: string }) {
	return (
		<radialGradient id={id} cx=".32" cy=".16" r=".91">
			<stop stopColor={`color-mix(in oklab, ${color} 38%, ${paper})`} />
			<stop offset=".56" stopColor={color} />
			<stop
				offset=".94"
				stopColor={`color-mix(in oklab, ${color} 76%, ${ink})`}
			/>
			<stop offset="1" stopColor={color} />
		</radialGradient>
	)
}

function Letter() {
	const id = useId()
	return (
		<g>
			<SoftLight
				id={id}
				color="color-mix(in oklab, var(--brand-periwinkle) 45%, var(--brand-paper))"
			/>
			<path
				d="M-28-25Q-28-35-18-35H9L28-16V25Q28 35 18 35H-18Q-28 35-28 25Z"
				fill={`url(#${id})`}
			/>
			<path d="M9-35V-23Q9-16 16-16H28" fill={paper} />
			<path
				d="M-17-17h14M-17-4h33M-17 7h33M-17 18h17"
				stroke={violet}
				strokeWidth="5"
				strokeLinecap="round"
			/>
		</g>
	)
}

function Photo() {
	const id = useId()
	return (
		<g>
			<SoftLight
				id={id}
				color="color-mix(in oklab, var(--brand-periwinkle) 80%, var(--brand-paper))"
			/>
			<SoftLight id={`${id}-sun`} color="var(--warning)" />
			<SoftLight id={`${id}-hill`} color={mint} />
			<rect
				x="-45"
				y="-33"
				width="90"
				height="71"
				rx="13"
				fill="color-mix(in oklab, var(--brand-periwinkle) 46%, var(--brand-paper))"
			/>
			<rect x="-45" y="-36" width="90" height="71" rx="13" fill={paper} />
			<rect
				x="-40"
				y="-31"
				width="80"
				height="57"
				rx="9"
				fill={`url(#${id})`}
			/>
			<circle cx="18" cy="-14" r="10" fill={`url(#${id}-sun)`} />
			<path
				d="M-40 9L-26-11Q-21-18-15-11L1 6L9 0Q14-4 20 2L40 16V18Q40 26 31 26H-31Q-40 26-40 17Z"
				fill="color-mix(in oklab, var(--brand-periwinkle) 72%, var(--brand-ink))"
			/>
			<path
				d="M-40 10Q-20 18 5 8Q25 1 40 7V17Q40 26 31 26H-31Q-40 26-40 17Z"
				fill={`url(#${id}-hill)`}
			/>
			<path
				d="M-39 20Q-22 11 0 17T40 15V17Q40 26 31 26H-31Q-37 26-39 20"
				fill="color-mix(in oklab, var(--brand-mint) 55%, var(--brand-ink))"
			/>
		</g>
	)
}

function Message() {
	const id = useId()
	return (
		<g>
			<SoftLight id={id} color="var(--warning)" />
			<path
				d="M-35-6Q-35-27-14-27H14Q35-27 35-6V2Q35 22 14 22H-3L-16 31Q-21 34-20 28L-19 22Q-35 20-35 2Z"
				fill={`url(#${id})`}
			/>
			<path
				d="M-26-11Q-24-19-14-19"
				fill="none"
				stroke={paper}
				opacity=".6"
				strokeWidth="3"
				strokeLinecap="round"
			/>
			<g fill={ink} opacity=".78">
				<circle cx="-14" cy="-2" r="4" />
				<circle cy="-2" r="4" />
				<circle cx="14" cy="-2" r="4" />
			</g>
		</g>
	)
}

export function Folder({ save = false }: { save?: boolean }) {
	const id = useId()
	return (
		<g>
			<SoftLight id={id} color={mint} />
			<path
				d="M-50-21Q-50-33-38-33H-19Q-15-33-11-29L-5-23H38Q50-23 50-11V23Q50 35 38 35H-38Q-50 35-50 23Z"
				fill={violet}
			/>
			<g transform="translate(-14 -12) rotate(-8) scale(.74)">
				<Letter />
			</g>
			<g transform="translate(13 -12) rotate(7) scale(.68)">
				<Photo />
			</g>
			<path
				d="M-49-10H49Q56-10 54-1L49 26Q47 37 36 37H-36Q-47 37-49 26L-54-1Q-56-10-49-10Z"
				fill={`url(#${id})`}
			/>
			<path
				d="M-52-4Q-52-8-46-8H43"
				fill="none"
				stroke={paper}
				opacity=".5"
				strokeWidth="2"
				strokeLinecap="round"
			/>
			{save && (
				<DownloadSimpleIcon
					x={-14}
					y={-1}
					size={28}
					color={ink}
					weight="bold"
				/>
			)}
		</g>
	)
}

export function PickArt({ kind }: { kind: 'files' | 'folder' | 'text' }) {
	const Picture = { files: Photo, folder: Folder, text: Message }[kind]
	return (
		<svg
			aria-hidden="true"
			viewBox="-57 -46 114 92"
			className="size-12 h-9.5 max-w-full opacity-100"
		>
			<Picture />
		</svg>
	)
}

export function TransferArt({ direction }: { direction: 'send' | 'receive' }) {
	return (
		<svg aria-hidden="true" viewBox="0 0 320 120" className="w-full max-w-80">
			<g fill="none" stroke="var(--primary)" opacity=".32">
				<ellipse
					cx="160"
					cy="62"
					rx="138"
					ry="40"
					transform="rotate(-7 160 62)"
				/>
				<ellipse
					cx="160"
					cy="62"
					rx="110"
					ry="48"
					transform="rotate(12 160 62)"
				/>
			</g>
			<g fill={gold}>
				<path d="M61 22Q62 28 68 29Q62 30 61 36Q60 30 54 29Q60 28 61 22M257 80Q258 86 264 87Q258 88 257 94Q256 88 250 87Q256 86 257 80M230 15Q231 19 234 19Q231 20 230 23Q229 20 226 19Q229 19 230 15" />
			</g>
			<circle cx="270" cy="43" r="3" fill={violet} />
			<circle cx="45" cy="78" r="3" fill={violet} />
			{direction === 'send' ? (
				<>
					<g transform="translate(99 60) rotate(-17)">
						<Letter />
					</g>
					<g transform="translate(226 56) rotate(14) scale(.97)">
						<Message />
					</g>
					<g transform="translate(153 62) rotate(-5) scale(1.13)">
						<Photo />
					</g>
				</>
			) : (
				<g transform="translate(160 63) rotate(-5) scale(1.24)">
					<Folder save />
				</g>
			)}
		</svg>
	)
}

export function AppAccessArt() {
	return (
		<svg
			aria-hidden="true"
			className="mx-auto w-full max-w-80"
			viewBox="0 0 320 116"
		>
			<path
				d="M43 66 Q152 -12 275 63"
				fill="none"
				stroke="var(--primary)"
				strokeWidth="2"
				strokeDasharray="4 5"
			/>
			<g transform="rotate(-5 46 64)">
				<rect
					x="13"
					y="33"
					width="65"
					height="59"
					rx="13"
					fill={
						'color-mix(in oklab, var(--brand-periwinkle) 49%, var(--brand-paper))'
					}
				/>
				<path
					d="M24 40h13"
					stroke={ink}
					strokeWidth="3"
					strokeDasharray="3 2"
				/>
				<rect
					x="18"
					y="46"
					width="55"
					height="41"
					rx="8"
					fill={
						'color-mix(in oklab, var(--brand-periwinkle) 42%, var(--brand-ink))'
					}
				/>
				<ImageSquareIcon x={30} y={51} size={31} color={paper} />
			</g>
			<g transform="translate(160 33) rotate(9) scale(.64)">
				<Photo />
			</g>
			<g transform="translate(256 63) rotate(4)">
				<Folder />
			</g>
			<ArrowRightIcon size={26} x={146} y={67} color="var(--primary)" />
			<path d="M112 3q0 6 6 6q-6 0-6 6q0-6-6-6q6 0 6-6" fill={gold} />
		</svg>
	)
}
