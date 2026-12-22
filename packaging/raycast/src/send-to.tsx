import {
	Action,
	ActionPanel,
	Color,
	getApplications,
	Icon,
	List,
	open,
	showHUD,
	showToast,
	Toast,
} from '@raycast/api'
import { useEffect, useState } from 'react'
import { ask, type Device, Refused, sentMessage } from './waft'

type What = { title: string; args: string[] }
type Ready = { app: string; what: What; devices: Device[] }

/** Lists the user's devices and contacts, and sends to the one they pick.
 * `what` is what to send, or null when nothing is selected. */
export function SendTo({ what }: { what: () => Promise<What | null> }) {
	const [ready, setReady] = useState<Ready | 'nothing' | Refused>()

	useEffect(() => {
		prepare(what).then(setReady, (error) => setReady(Refused.from(error)))
	}, [what])

	if (ready === 'nothing') {
		return (
			<Message
				icon={Icon.Finder}
				title="No Files Selected"
				description="Select files or folders in Finder, then run this again."
			/>
		)
	}
	if (ready instanceof Refused) return <CannotSend why={ready} />
	return (
		<List isLoading={!ready} searchBarPlaceholder="Find a device or person">
			<List.EmptyView
				icon={Icon.Devices}
				{...(!ready
					? { title: 'Asking Waft…' }
					: ready.devices.length > 0
						? { title: 'Nobody Found' }
						: {
								title: 'No Devices Yet',
								description: 'Add a device or person in Waft first.',
							})}
				actions={
					ready && (
						<ActionPanel>
							<OpenWaft />
						</ActionPanel>
					)
				}
			/>
			<List.Section title={ready?.what.title}>
				{ready?.devices.map((device) => (
					<List.Item
						key={device.id}
						icon={device.kind === 'myDevice' ? Icon.Devices : Icon.Person}
						title={device.name}
						accessories={[
							device.online
								? { tag: { value: 'Online', color: Color.Green } }
								: { text: 'Sends when online' },
						]}
						actions={
							<ActionPanel>
								<Action
									icon={Icon.Upload}
									title="Send"
									onAction={() => send(ready.app, ready.what.args, device)}
								/>
							</ActionPanel>
						}
					/>
				))}
			</List.Section>
		</List>
	)
}

async function prepare(
	what: () => Promise<What | null>
): Promise<Ready | 'nothing'> {
	const chosen = await what()
	if (!chosen) return 'nothing'
	const app = await waftApp()
	const { devices } = await ask(app, ['devices'])
	return { app, what: chosen, devices: devices ?? [] }
}

async function waftApp() {
	const apps = await getApplications()
	const waft = apps.find((app) => app.bundleId === 'app.usewaft.desktop')
	if (!waft) throw new Refused('notInstalled')
	return waft.path
}

async function send(app: string, args: string[], device: Device) {
	// Waft reads big files through before it answers.
	const toast = await showToast({
		style: Toast.Style.Animated,
		title: 'Preparing…',
	})
	try {
		const { sent } = await ask(app, ['send', '--to', device.id, ...args])
		await showHUD(sentMessage(device.name, sent?.queued ?? false))
	} catch (error) {
		const why = Refused.from(error)
		toast.style = Toast.Style.Failure
		toast.title = 'Not Sent'
		toast.message = why.message
	}
}

function CannotSend({ why }: { why: Refused }) {
	switch (why.code) {
		case 'notInstalled':
			return (
				<Message
					icon={Icon.Download}
					title="Waft Isn't Installed"
					description="Get the Mac app, open it and add your phone or another device."
					action={
						<Action.OpenInBrowser title="Get Waft" url="https://usewaft.app" />
					}
				/>
			)
		case 'turnedOff':
			return (
				<Message
					icon={Icon.Lock}
					title="Waft Doesn't Let Other Apps Send"
					description="In Waft, open Settings > App access and turn on “Let other apps send with Waft”."
					action={
						<Action
							icon={Icon.Gear}
							title="Open Waft's Settings"
							onAction={() => open('waft://settings')}
						/>
					}
				/>
			)
		case 'tooOld':
			return (
				<Message
					icon={Icon.Download}
					title="Update Waft"
					description="This version of Waft can't send for other apps yet."
					action={<OpenWaft />}
				/>
			)
		default:
			return (
				<Message
					icon={Icon.Warning}
					title="Waft Didn't Answer"
					description={why.message}
					action={<OpenWaft />}
				/>
			)
	}
}

const OpenWaft = () => (
	<Action
		icon={Icon.AppWindow}
		title="Open Waft"
		onAction={() => open('waft://people')}
	/>
)

function Message(props: {
	icon: Icon
	title: string
	description: string
	action?: React.ReactNode
}) {
	const { action, ...view } = props
	return (
		<List>
			<List.EmptyView {...view} actions={<ActionPanel>{action}</ActionPanel>} />
		</List>
	)
}
