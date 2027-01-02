// Every main feature in plain words: what the Features page, the home page's flower and the
// release timeline show. One entry is one seed. No astro: imports, so `node --test` can read it.
//
// - Building something new: add it with its `issue` and a `state`. While the page builds, the
//   issue's column on the board (data/board.ts) wins over `state`.
// - Merged: set `since` to the version that will ship it. Until that version is published the
//   seed reads "In the next release"; the first build after it moves onto the flower.
import type { Board } from './board'

export const states = {
	shipped: 'In Waft today',
	next: 'In the next release',
	building: 'Being built',
	planned: 'Planned',
	idea: 'Ideas',
} as const
export type State = keyof typeof states

export const groups = {
	own: 'Between your own devices',
	people: 'With people you know',
	anyone: 'With anyone, no app needed',
	calm: 'Small things that help',
	get: 'On every device',
	open: 'For tinkerers and developers',
} as const
export type Group = keyof typeof groups

interface Entry {
	slug: string
	name: string
	text: string
	group: Group
	/** The stable version that shipped it, or will. */
	since?: string
	issue?: number
	state?: 'building' | 'planned' | 'idea'
}

export interface Feature extends Omit<Entry, 'state'> {
	state: State
}

export const entries: Entry[] = [
	// 0.8.0
	{
		slug: 'nearby',
		name: 'Nearby',
		group: 'people',
		since: '0.8.0',
		text: 'People on the same Wi-Fi show up by themselves. Pick one and send.',
	},
	{
		slug: 'pair-once',
		name: 'Pair once',
		group: 'own',
		since: '0.8.0',
		text: 'Connect two devices with a code or a QR code. After that they find each other from anywhere.',
	},
	{
		slug: 'share-link',
		name: 'Share with a link',
		group: 'anyone',
		since: '0.8.0',
		text: 'Make a link or a QR code, and the other person opens it. The files still come straight from your device.',
	},
	{
		slug: 'browser',
		name: 'Works in a browser',
		group: 'anyone',
		since: '0.8.0',
		text: 'Someone without Waft can receive files on a web page. There is nothing to install.',
	},
	{
		slug: 'other-apps',
		name: 'LocalSend and Magic Wormhole',
		group: 'open',
		since: '0.8.0',
		text: 'Send to nearby LocalSend devices, or use a Magic Wormhole code, without leaving Waft.',
	},
	{
		slug: 'answer-from-notification',
		name: 'Answer from the notification',
		group: 'calm',
		since: '0.8.0',
		text: 'Accept or decline a send without opening Waft first.',
	},
	// 0.9.0
	{
		slug: 'hold-sends',
		name: 'Sends that wait',
		group: 'people',
		since: '0.9.0',
		text: 'If someone is offline, a computer you choose keeps the send and delivers it when they are back. It is encrypted, so that computer cannot read it.',
	},
	{
		slug: 'devices-map',
		name: 'Devices map',
		group: 'own',
		since: '0.9.0',
		text: 'See your devices and contacts around you, and how each one is connected.',
	},
	{
		slug: 'choose-folders',
		name: 'Choose where files go',
		group: 'calm',
		since: '0.9.0',
		text: 'Pick the folder for everything you receive, or a different one for each person or device.',
	},
	// 0.10.0
	{
		slug: 'send-to-person',
		name: 'Send to a person',
		group: 'people',
		since: '0.10.0',
		text: 'Waft asks on each of their devices, and they take it on whichever is in their hand.',
	},
	{
		slug: 'in-sync',
		name: 'Devices stay in step',
		group: 'own',
		since: '0.10.0',
		text: 'Your contacts, your rules and your photo are the same on every device you own.',
	},
	{
		slug: 'request-files',
		name: 'Ask for files',
		group: 'anyone',
		since: '0.10.0',
		text: 'Send someone a link, and they send files to you from their browser.',
	},
	{
		slug: 'text-and-links',
		name: 'Text and links',
		group: 'own',
		since: '0.10.0',
		text: 'Send a note or a link to another device. It arrives ready to copy.',
	},
	{
		slug: 'drop-folders',
		name: 'Drop folders',
		group: 'people',
		since: '0.10.0',
		text: 'Save a file in a folder and it goes to one person by itself. They agree once, the first time.',
	},
	{
		slug: 'explorer',
		name: 'Right-click to send on Windows',
		group: 'own',
		since: '0.10.0',
		text: 'Choose “Send with Waft” on any file in Explorer.',
	},
	{
		slug: 'no-wifi-qr',
		name: 'Send without Wi-Fi',
		group: 'people',
		since: '0.10.0',
		text: 'An Android phone makes its own network. The phone next to it scans a QR code to join.',
	},
	{
		slug: 'updates',
		name: 'Updates by itself',
		group: 'get',
		since: '0.10.0',
		text: 'On a computer, a new version installs while you are not using Waft.',
	},
	{
		slug: 'live-progress',
		name: 'Live progress on Android',
		group: 'calm',
		since: '0.10.0',
		text: 'Follow a send from the notification after you leave the app.',
	},
	{
		slug: 'undo',
		name: 'Undo a decline',
		group: 'people',
		since: '0.10.0',
		text: 'Declined by mistake? You have five seconds to take it back before the sender knows.',
	},
	// 0.11.0
	{
		slug: 'wake-phones',
		name: 'Wakes a sleeping phone',
		group: 'people',
		since: '0.11.0',
		text: 'A send reaches an Android phone even when Waft is closed on it.',
	},
	{
		slug: 'no-duplicates',
		name: 'No file twice',
		group: 'calm',
		since: '0.11.0',
		text: 'A file you already have is not received again.',
	},
	// 0.12.0 to 0.14.0
	{
		slug: 'browser-recovery',
		name: 'Safer browser downloads',
		group: 'anyone',
		since: '0.12.0',
		text: 'If a download was not saved, save it again without receiving it a second time.',
	},
	{
		slug: 'hold-from-phone',
		name: 'Hand it to your computer',
		group: 'own',
		since: '0.13.0',
		text: 'Your phone passes a send to your computer, so it still arrives if your phone is off.',
	},
	{
		slug: 'resume',
		name: 'Picks up where it stopped',
		group: 'calm',
		since: '0.14.0',
		text: 'If the connection drops, the send goes on by itself when it comes back.',
	},
	{
		slug: 'check-delivery',
		name: 'Check delivery',
		group: 'calm',
		since: '0.14.0',
		text: 'Not sure it arrived? Waft asks the other device and tells you.',
	},
	{
		slug: 'retry-missing',
		name: 'Retry only what failed',
		group: 'calm',
		since: '0.14.0',
		text: 'Send to several people, then retry just the files and the people that were missed.',
	},
	{
		slug: 'hide-names',
		name: 'Private notifications',
		group: 'calm',
		since: '0.14.0',
		text: 'Hide names and file names, so a locked screen gives nothing away.',
	},
	// 0.15.0 and 0.16
	{
		slug: 'app-access',
		name: 'Send from scripts and AI agents',
		group: 'open',
		since: '0.15.0',
		text: 'Other programs can swap files with Waft. You choose the folder, how long it lasts, and whether to ask each time.',
	},
	{
		slug: 'peerdrop',
		name: 'Built on an open protocol',
		group: 'open',
		since: '0.16.0',
		text: 'Waft runs on PeerDrop, a free specification that any app can use to swap files with it.',
	},
	{
		slug: 'animal-faces',
		name: 'A face for every device',
		group: 'own',
		since: '0.16.0',
		text: 'Pick one of 48 animals, a photo or an icon, and tell your devices apart at a glance.',
	},
	{
		slug: 'spoken-codes',
		name: 'Codes you can say out loud',
		group: 'people',
		since: '0.16.0',
		text: 'Pair on the same Wi-Fi with a number and three words.',
	},
	{
		slug: 'send-now',
		name: 'Send now',
		group: 'calm',
		since: '0.16.1',
		text: 'Skip the five-second countdown when you are in a hurry.',
	},
	// 0.17.0
	{
		slug: 'mac-menu-bar',
		name: 'Mac menu bar',
		group: 'own',
		since: '0.17.0',
		issue: 747,
		text: 'Drop files on your devices and people, or send what you copied, without opening the window.',
	},
	{
		slug: 'finder',
		name: 'Right-click to send on a Mac',
		group: 'own',
		since: '0.17.0',
		text: 'Choose “Send with Waft” on files and folders in Finder.',
	},
	{
		slug: 'command-line',
		name: 'Command line on a Mac',
		group: 'open',
		since: '0.17.0',
		issue: 748,
		text: 'Send files from a terminal or from another app, once you allow it.',
	},
	{
		slug: 'smart-notifications',
		name: 'Notifications that open the right thing',
		group: 'calm',
		since: '0.17.0',
		issue: 771,
		text: 'Tap one to go straight to that send, watch it arrive, and open the file.',
	},
	{
		slug: 'instant-start',
		name: 'Sends start at once',
		group: 'calm',
		since: '0.17.0',
		issue: 740,
		text: 'Less waiting before a send begins, and you hear sooner how it ended.',
	},
	// 0.18.0
	{
		slug: 'android-offline',
		name: 'Android to Android, no Wi-Fi or QR code',
		group: 'people',
		since: '0.18.0',
		issue: 572,
		text: 'Two phones find each other over Bluetooth and make their own connection. Turn it on in Settings on both.',
	},
	{
		slug: 'scan-in-app',
		name: 'Scan a code inside Waft',
		group: 'people',
		since: '0.18.0',
		issue: 177,
		text: 'Add a contact with the camera, without leaving the app.',
	},
	{
		slug: 'lighter-web',
		name: 'A lighter web version',
		group: 'anyone',
		since: '0.18.0',
		issue: 272,
		text: 'A smaller download, so the browser page opens faster.',
	},
	// 0.19.0
	{
		slug: 'remove-history-entry',
		name: 'Remove one entry from History',
		group: 'calm',
		since: '0.19.0',
		issue: 854,
		text: 'Open a send or receive and choose Remove from History. Your files stay where they are.',
	},
	{
		slug: 'held-route',
		name: 'Follow a held send',
		group: 'own',
		since: '0.19.0',
		issue: 846,
		text: 'The Send screen shows which device is holding your files and who is waiting for them.',
	},
	{
		slug: 'colour-theme',
		name: 'Your colour on every screen',
		group: 'calm',
		since: '0.19.0',
		issue: 845,
		text: 'Pick one of six colours in Settings under Appearance. It follows you through Waft.',
	},
	{
		slug: 'motion',
		name: 'See what just changed',
		group: 'calm',
		since: '0.19.0',
		issue: 853,
		text: 'A small movement draws your eye when a device pairs, a file arrives or a send finishes.',
	},
	// In the air
	{
		slug: 'raycast',
		name: 'Send from Raycast',
		group: 'own',
		issue: 749,
		state: 'building',
		text: 'Send the selected files or your clipboard from the Raycast launcher on a Mac.',
	},
	{
		slug: 'linux-right-click',
		name: 'Right-click to send on Linux',
		group: 'own',
		issue: 141,
		state: 'building',
		text: '“Send with Waft” in the Linux file manager.',
	},
	{
		slug: 'server',
		name: 'A server that holds sends',
		group: 'open',
		issue: 291,
		state: 'building',
		text: 'Run Waft on a Raspberry Pi or a home server, so sends can wait there day and night.',
	},
	{
		slug: 'google-play',
		name: 'Waft on Google Play',
		group: 'get',
		issue: 17,
		state: 'building',
		text: 'It is in a closed test now. Testers help us open it to everyone.',
	},
	{
		slug: 'iphone',
		name: 'iPhone and iPad',
		group: 'get',
		issue: 30,
		state: 'planned',
		text: 'The Waft app for Apple’s phones and tablets. Until then they can use the web version.',
	},
	{
		slug: 'mac-signed',
		name: 'Mac install without the warning',
		group: 'get',
		issue: 750,
		state: 'planned',
		text: 'Open Waft the first time without a detour through Privacy & Security, and find it in the Share menu.',
	},
	{
		slug: 'iphone-android-offline',
		name: 'iPhone to Android, no network',
		group: 'people',
		issue: 252,
		state: 'planned',
		text: 'Send between the two with no Wi-Fi around.',
	},
	{
		slug: 'iphone-offline',
		name: 'iPhone to iPhone, no network',
		group: 'people',
		issue: 253,
		state: 'planned',
		text: 'Send between two iPhones with no Wi-Fi around.',
	},
	{
		slug: 'without-google',
		name: 'Phones without Google',
		group: 'open',
		issue: 324,
		state: 'planned',
		text: 'Wake Android phones that have no Google services, through UnifiedPush.',
	},
	{
		slug: 'own-relay',
		name: 'Your own relay',
		group: 'open',
		issue: 323,
		state: 'building',
		text: 'Add your own server for the times two devices cannot link directly and the usual servers are down.',
	},
	{
		slug: 'shared-folders',
		name: 'Shared folders',
		group: 'own',
		issue: 155,
		state: 'idea',
		text: 'Keep a folder the same on two devices, one way or both ways.',
	},
	{
		slug: 'groups',
		name: 'Groups and rooms',
		group: 'people',
		issue: 166,
		state: 'idea',
		text: 'Send to a group that people can join and leave.',
	},
	{
		slug: 'long-links',
		name: 'Links that last a month',
		group: 'anyone',
		issue: 137,
		state: 'idea',
		text: 'Your always-on computer keeps serving a link after you close your laptop.',
	},
	{
		slug: 'link-password',
		name: 'Password on a link',
		group: 'anyone',
		issue: 138,
		state: 'idea',
		text: 'For links that people might forward.',
	},
	{
		slug: 'your-logo',
		name: 'Your logo on the download page',
		group: 'anyone',
		issue: 139,
		state: 'idea',
		text: 'A delivery to a client looks like it comes from you.',
	},
	{
		slug: 'volunteer-holders',
		name: 'Volunteer computers',
		group: 'open',
		issue: 143,
		state: 'idea',
		text: 'People lend space to hold encrypted sends for others. They cannot read them.',
	},
]

/** Where each feature stands, given the published versions and, when it loaded, the board. */
export function resolveFeatures(
	published: string[],
	board?: Board,
	list: Entry[] = entries
): Feature[] {
	const column = (issue?: number) =>
		(['building', 'planned', 'heard'] as const).find((key) =>
			board?.[key].some((card) => card.number === issue)
		)
	return list.map((entry) => {
		if (entry.since)
			return {
				...entry,
				state: published.includes(entry.since) ? 'shipped' : 'next',
			}
		const live = column(entry.issue)
		return {
			...entry,
			state: live === 'heard' ? 'idea' : (live ?? entry.state ?? 'idea'),
		}
	})
}
