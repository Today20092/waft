// The pictures on /whats-new: what each release brought, shown instead of told. One list for each
// stable version; components/Picture.astro draws every kind. No astro: imports, so `node --test`
// can read it.
//
// For a new release, pick the kind that shows the change. A speedup is `bars`, with numbers someone
// measured before and after, and the pull request that has them. A new kind is the last resort.
import type { IconName } from './icons'

/** A device, person or thing on a route: an icon, one of the app's animal faces, or a person's devices. */
export interface Stop {
	label: string
	icon?: IconName
	face?: string
	/** Several devices of one person; the send lands on the first. */
	devices?: IconName[]
	/** Small mark on the corner. */
	badge?: IconName
	/** Offline, asleep or switched off. */
	away?: boolean
}

export type Picture = {
	/** What the person can do now, in eight words or fewer. */
	title: string
	/** Its entry in features.ts. */
	feature?: string
} & (
	| {
			kind: 'bars'
			rows: { label: string; before: number; after: number; unit: string }[]
			note: string
			prs: number[]
	  }
	| { kind: 'route'; stops: Stop[]; back?: boolean }
	| { kind: 'menu'; items: string[]; submenu?: string }
	| {
			kind: 'notice'
			face?: string
			heading: string
			text: string
			progress?: number
			buttons?: string[]
	  }
	| { kind: 'people'; rows: { face: string; name: string; got: boolean }[] }
	| { kind: 'panel'; rows: { face: string; name: string; online: boolean }[] }
	| { kind: 'faces'; faces: string[] }
	| { kind: 'code'; parts: string[] }
	| { kind: 'terminal'; lines: string[] }
	| { kind: 'access'; rows: [IconName, string][] }
	| { kind: 'icons'; icons: [IconName, string][] }
	| { kind: 'map'; faces: string[] }
	| { kind: 'resume' }
	| { kind: 'countdown' }
)

export const pictures: Record<string, Picture[]> = {
	'0.19.0': [
		{
			kind: 'notice',
			title: 'Remove one entry and keep the file',
			feature: 'remove-history-entry',
			face: 'frog',
			heading: 'From Alex',
			text: 'Trip photos',
			buttons: ['Remove from History', 'Close'],
		},
		{
			kind: 'route',
			title: 'Follow a held send on the Send screen',
			feature: 'held-route',
			stops: [
				{ icon: 'DeviceMobile', label: 'You', badge: 'Check' },
				{ icon: 'Desktop', label: 'Holding it' },
				{ face: 'owl', label: 'Sam is offline', away: true },
			],
		},
		{
			kind: 'menu',
			title: 'Choose a colour for every screen',
			feature: 'colour-theme',
			items: ['Appearance', 'Colour theme'],
			submenu: 'Teal',
		},
		{
			kind: 'icons',
			title: 'Spot a change as it happens',
			feature: 'motion',
			icons: [
				['Link', 'Paired'],
				['DownloadSimple', 'Received'],
				['CheckCircle', 'Sent'],
			],
		},
	],
	'0.18.0': [
		{
			kind: 'route',
			title: 'Android to Android with no network',
			feature: 'android-offline',
			back: true,
			stops: [
				{ icon: 'DeviceMobile', label: 'Your Android' },
				{ icon: 'DeviceMobile', label: 'Their Android' },
			],
		},
		{
			kind: 'route',
			title: 'Scan a code inside Waft',
			feature: 'scan-in-app',
			stops: [
				{ icon: 'DeviceMobile', label: 'Your phone', badge: 'QrCode' },
				{ face: 'frog', label: 'Alex', badge: 'Check' },
			],
		},
		{
			kind: 'route',
			title: 'See where a waiting send is',
			stops: [
				{ icon: 'Laptop', label: 'Sent', badge: 'Check' },
				{ icon: 'Desktop', label: 'Holding it' },
				{ face: 'owl', label: 'Not yet', away: true },
			],
		},
	],
	'0.17.0': [
		{
			kind: 'bars',
			title: 'Sends start at once',
			feature: 'instant-start',
			rows: [
				{
					label: 'Start sending 1,000 small files',
					before: 1125,
					after: 65,
					unit: 'ms',
				},
				{ label: 'Pair two devices', before: 351, after: 36, unit: 'ms' },
				{ label: 'Find a device nearby', before: 184, after: 90, unit: 'ms' },
			],
			note: 'Median of 4 runs on one Windows PC. 1,000 ms is one second.',
			prs: [755],
		},
		{
			kind: 'panel',
			title: 'Send from the Mac menu bar',
			feature: 'mac-menu-bar',
			rows: [
				{ face: 'koala', name: 'My phone', online: true },
				{ face: 'frog', name: 'Alex', online: true },
				{ face: 'owl', name: 'Sam', online: false },
			],
		},
		{
			kind: 'menu',
			title: 'Right-click to send on a Mac',
			feature: 'finder',
			items: ['Open', 'Rename', 'Services'],
			submenu: 'Send with Waft',
		},
		{
			kind: 'notice',
			title: 'Tap a notification, see that file',
			feature: 'smart-notifications',
			face: 'frog',
			heading: 'From Alex',
			text: 'Trip photos',
			progress: 64,
		},
		{
			kind: 'terminal',
			title: 'Send from a Mac terminal',
			feature: 'command-line',
			lines: ['waft send --to "Pixel 8" photo.jpg'],
		},
	],
	'0.16.2': [
		{
			kind: 'bars',
			title: 'Waiting files arrive sooner',
			rows: [
				{
					label: 'Back online after 15 seconds',
					before: 15.7,
					after: 1.1,
					unit: 's',
				},
				{
					label: 'Back online after 95 seconds',
					before: 14.1,
					after: 1.4,
					unit: 's',
				},
			],
			note: 'Time until a held file arrives, between two computers on one network.',
			prs: [727],
		},
		{
			kind: 'route',
			title: 'Nearby works with a VPN on',
			stops: [
				{ icon: 'Laptop', label: 'VPN on', badge: 'ShieldCheck' },
				{ icon: 'DeviceMobile', label: 'Nearby' },
			],
		},
	],
	'0.16.1': [
		{
			kind: 'bars',
			title: 'Hand a send over, then close Waft',
			rows: [
				{
					label: 'Speed to the computer that holds it',
					before: 5.3,
					after: 44.9,
					unit: 'MiB/s',
				},
			],
			note: 'A 64 MiB file, measured on one PC. Longer is better here.',
			prs: [681],
		},
		{
			kind: 'countdown',
			title: 'Skip the countdown',
			feature: 'send-now',
		},
	],
	'0.16.0': [
		{
			kind: 'faces',
			title: 'A face for every device',
			feature: 'animal-faces',
			faces: [
				'fox',
				'panda',
				'penguin',
				'tiger',
				'octopus',
				'giraffe',
				'red-panda',
				'whale',
				'toucan',
				'hedgehog',
			],
		},
		{
			kind: 'code',
			title: 'Codes you can say out loud',
			feature: 'spoken-codes',
			parts: ['42', 'river', 'lemon', 'cloud'],
		},
		{
			kind: 'route',
			title: 'Update every device to connect',
			back: true,
			stops: [
				{ icon: 'Laptop', label: '0.16', badge: 'Check' },
				{ icon: 'DeviceMobile', label: '0.16', badge: 'Check' },
			],
		},
	],
	'0.15.0': [
		{
			kind: 'route',
			title: 'Swap files with scripts and AI agents',
			feature: 'app-access',
			back: true,
			stops: [
				{ icon: 'Code', label: 'Your script' },
				{ icon: 'Laptop', label: 'Waft' },
			],
		},
		{
			kind: 'access',
			title: 'You decide what a program may do',
			feature: 'app-access',
			rows: [
				['Folder', 'Only this folder'],
				['ClockClockwise', 'Only for a while'],
				['Check', 'Ask me each time'],
			],
		},
	],
	'0.14.0': [
		{
			kind: 'resume',
			title: 'Picks up where it stopped',
			feature: 'resume',
		},
		{
			kind: 'people',
			title: 'Retry only who missed it',
			feature: 'retry-missing',
			rows: [
				{ face: 'frog', name: 'Alex', got: true },
				{ face: 'owl', name: 'Sam', got: false },
				{ face: 'koala', name: 'Noor', got: true },
			],
		},
		{
			kind: 'notice',
			title: 'Hide names on a locked screen',
			feature: 'hide-names',
			heading: 'Waft',
			text: 'Someone wants to send you something',
			buttons: ['Accept', 'Decline'],
		},
	],
	'0.13.0': [
		{
			kind: 'route',
			title: 'Your phone can switch off',
			feature: 'hold-from-phone',
			stops: [
				{ icon: 'DeviceMobile', label: 'Off', badge: 'Moon', away: true },
				{ icon: 'Desktop', label: 'Sends it later' },
				{ face: 'owl', label: 'Sam' },
			],
		},
	],
	'0.12.0': [
		{
			kind: 'route',
			title: 'Save a download again',
			feature: 'browser-recovery',
			stops: [
				{ icon: 'Browser', label: 'Not saved', badge: 'X' },
				{ icon: 'Folder', label: 'Saved', badge: 'Check' },
			],
		},
	],
	'0.11.0': [
		{
			kind: 'bars',
			title: 'Small files and Nearby are faster',
			rows: [
				{
					label: 'Send 5,000 small files',
					before: 17.7,
					after: 10.1,
					unit: 's',
				},
				{ label: 'Find a device nearby', before: 528, after: 40, unit: 'ms' },
			],
			note: 'Measured on one Windows PC.',
			prs: [452, 432],
		},
		{
			kind: 'route',
			title: 'Wakes a sleeping phone',
			feature: 'wake-phones',
			stops: [
				{ icon: 'Laptop', label: 'You' },
				{ icon: 'DeviceMobile', label: 'Asleep', badge: 'Bell', away: true },
			],
		},
	],
	'0.10.0': [
		{
			kind: 'route',
			title: 'Send to a person, on any device',
			feature: 'send-to-person',
			stops: [
				{ icon: 'Laptop', label: 'You' },
				{
					devices: ['DeviceMobile', 'Laptop', 'Desktop'],
					label: 'Alex’s devices',
				},
			],
		},
		{
			kind: 'route',
			title: 'Ask for files with a link',
			feature: 'request-files',
			stops: [
				{ icon: 'Browser', label: 'Their browser', badge: 'Link' },
				{ icon: 'Laptop', label: 'You' },
			],
		},
		{
			kind: 'menu',
			title: 'Right-click to send on Windows',
			feature: 'explorer',
			items: ['Open', 'Copy', 'Send with Waft'],
		},
		{
			kind: 'route',
			title: 'Save a file, and it’s sent',
			feature: 'drop-folders',
			stops: [
				{ icon: 'Folder', label: 'Drop folder' },
				{ face: 'frog', label: 'Alex' },
			],
		},
	],
	'0.9.0': [
		{
			kind: 'route',
			title: 'Sends wait for people who are offline',
			feature: 'hold-sends',
			stops: [
				{ icon: 'Laptop', label: 'You' },
				{ icon: 'Desktop', label: 'Holds it, locked', badge: 'LockSimple' },
				{ face: 'owl', label: 'Offline', badge: 'Moon', away: true },
			],
		},
		{
			kind: 'map',
			title: 'See your devices and people',
			feature: 'devices-map',
			faces: ['koala', 'frog', 'owl', 'lion', 'fox'],
		},
	],
	'0.8.0': [
		{
			kind: 'route',
			title: 'Straight across, encrypted',
			stops: [
				{ icon: 'DeviceMobile', label: 'You' },
				{ icon: 'Laptop', label: 'Them', badge: 'LockSimple' },
			],
		},
		{
			kind: 'icons',
			title: 'On every system, or in a browser',
			feature: 'browser',
			icons: [
				['WindowsLogo', 'Windows'],
				['AppleLogo', 'Mac'],
				['LinuxLogo', 'Linux'],
				['AndroidLogo', 'Android'],
				['Browser', 'Browser'],
			],
		},
		{
			kind: 'notice',
			title: 'Answer from the notification',
			feature: 'answer-from-notification',
			face: 'frog',
			heading: 'From Alex',
			text: 'Trip photos',
			buttons: ['Accept', 'Decline'],
		},
	],
}
