import {
	ArrowDownLeftIcon,
	ArrowRightIcon,
	DownloadSimpleIcon,
	ImageSquareIcon,
} from '@phosphor-icons/react'

const violet = 'var(--brand-periwinkle)'
const ink = 'var(--brand-ink)'
const paper = 'var(--brand-paper)'
const mint = 'var(--brand-mint)'
const gold = 'color-mix(in oklab, var(--warning) 65%, var(--brand-paper))'

function Letter() {
	return (
		<g fill={violet}>
			<rect
				x="-28"
				y="-35"
				width="56"
				height="70"
				rx="6"
				fill="color-mix(in oklab, var(--brand-periwinkle) 55%, var(--brand-paper))"
			/>
			<rect
				x="-19"
				y="-24"
				width="18"
				height="6"
				rx="3"
				fill={ink}
				opacity=".6"
			/>
			<path
				d="M-17-7h33M-17 3h33M-17 13h33M-17 23h17"
				stroke={violet}
				strokeWidth="4"
				strokeLinecap="round"
			/>
		</g>
	)
}

function Photo() {
	return (
		<>
			<rect x="-45" y="-36" width="90" height="72" rx="8" fill={paper} />
			<rect
				x="-40"
				y="-31"
				width="80"
				height="57"
				rx="5"
				fill="color-mix(in oklab, var(--brand-periwinkle) 76%, var(--brand-paper))"
			/>
			<circle cx="18" cy="-14" r="10" fill={gold} />
			<path
				d="M-40 4L-21-18 2 6 19-3 40 14V25H-40Z"
				fill="color-mix(in oklab, var(--brand-periwinkle) 70%, var(--brand-ink))"
			/>
			<path d="M-40 9Q-19 18 1 10T40 9V25H-40Z" fill={mint} />
			<path
				d="M-40 16Q-11 7 12 19L40 13V26H-40Z"
				fill="color-mix(in oklab, var(--brand-mint) 65%, var(--brand-ink))"
			/>
			<path
				d="M-15 14h18m5 3h8"
				stroke={paper}
				strokeWidth="1.5"
				strokeLinecap="round"
			/>
		</>
	)
}

function Message() {
	return (
		<g fill={gold}>
			<rect x="-35" y="-26" width="70" height="48" rx="14" />
			<path d="M-20 18V33L-3 19" />
			<g fill={ink} opacity=".7">
				<circle cx="-13" cy="-2" r="3.6" />
				<circle cy="-2" r="3.6" />
				<circle cx="13" cy="-2" r="3.6" />
			</g>
		</g>
	)
}

function Folder() {
	return (
		<>
			<path
				d="M-50-20Q-50-29-42-29H-14L-6-20H42Q49-20 49-12V29H-50Z"
				fill={violet}
			/>
			<g transform="translate(-3 -15) rotate(-7) scale(.64)">
				<Letter />
			</g>
			<g transform="translate(11 -10) rotate(7) scale(.69)">
				<Photo />
			</g>
			<path d="M-55-7H55L49 29Q48 35 41 35H-40Q-48 35-49 29Z" fill={mint} />
			<DownloadSimpleIcon
				x={-13}
				y={0}
				size={26}
				className="size-6.5 opacity-100"
				color={ink}
				weight="duotone"
			/>
		</>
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
				<path d="M61 22Q62 28 68 29Q62 30 61 36Q60 30 54 29Q60 28 61 22M245 77Q246 83 252 84Q246 85 245 91Q244 85 238 84Q244 83 245 77M230 15Q231 19 234 19Q231 20 230 23Q229 20 226 19Q229 19 230 15" />
			</g>
			<circle cx="270" cy="43" r="3" fill={violet} />
			<circle cx="45" cy="78" r="3" fill={violet} />
			{direction === 'send' ? (
				<>
					<g transform="translate(108 60) rotate(-17)">
						<Letter />
					</g>
					<g transform="translate(205 58) rotate(14) scale(.97)">
						<Message />
					</g>
					<g transform="translate(155 64) rotate(-5) scale(1.13)">
						<Photo />
					</g>
				</>
			) : (
				<>
					<g transform="translate(160 68) rotate(-5) scale(1.24)">
						<Folder />
					</g>
					<circle cx="213" cy="38" r="17" fill={ink} />
					<ArrowDownLeftIcon
						x={201}
						y={26}
						size={24}
						color={mint}
						weight="bold"
					/>
				</>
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
