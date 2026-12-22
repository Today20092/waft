import { SendTo } from './send-to'

export default function Command() {
	return <SendTo what={copied} />
}

// Waft reads the clipboard itself, and refuses what is marked as secret.
const copied = async () => ({
	title: 'Send Clipboard to',
	args: ['--clipboard'],
})
