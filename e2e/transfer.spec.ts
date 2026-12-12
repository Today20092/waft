import { randomBytes } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { type Browser, expect, type Page, test } from '@playwright/test'

// Two browser clients pair by invite link and send a file through the UI, over the public
// relay (browsers have no LAN path). Needs the browser core: `node crates/waft-web/build.mjs --dev`.
test.setTimeout(180_000)

async function client(browser: Browser): Promise<Page> {
	const context = await browser.newContext({
		viewport: { width: 390, height: 844 },
	})
	// No save dialogs in a headless run: receives fall back to a plain download.
	await context.addInitScript(() => {
		const w = window as {
			showSaveFilePicker?: unknown
			showDirectoryPicker?: unknown
		}
		delete w.showSaveFilePicker
		delete w.showDirectoryPicker
	})
	const page = await context.newPage()
	await page.goto('/contacts')
	return page
}

/** The relay addresses an invite link carries; empty until the client reaches the relay. */
const addrs = (link: string) =>
	JSON.parse(Buffer.from(link.split('#')[1], 'base64url').toString()).addr.addrs

test('two browsers pair and send a file; the bytes arrive intact', async ({
	browser,
}) => {
	const host = await client(browser)
	const joiner = await client(browser)

	// Opened right after page load: the core waits for the relay before showing a link (#192).
	await host.getByRole('button', { name: 'Add a contact' }).click()
	const link =
		(await host
			.getByRole('dialog')
			.getByText(/^https:\/\/usewaft\.app\/pair#/)
			.textContent({ timeout: 30_000 })) ?? ''
	expect(addrs(link), 'the invite link has no relay address').not.toEqual([])

	await joiner.getByRole('button', { name: 'Add a contact' }).click()
	await joiner
		.getByRole('textbox', { name: 'Enter their code or link' })
		.fill(link)
	await joiner
		.getByRole('dialog')
		.getByRole('button', { name: 'Add', exact: true })
		.click()
	// Each sound file loads the first time its cue plays (Sounds is on by default).
	const sound = (page: typeof host, name: string) =>
		page.waitForRequest(new RegExp(`/sounds/${name}.mp3$`), {
			timeout: 90_000,
		})
	// The host answers a pair request, so it hears the pairing finish.
	const paired = sound(host, 'done')
	await host
		.getByRole('dialog', { name: 'Pair request' })
		.getByRole('button', { name: 'Accept' })
		.click({ timeout: 60_000 })

	const file = randomBytes(64 * 1024)
	// Navigate inside the app: a reload would restart the joiner's core mid-pairing.
	await joiner.keyboard.press('Escape')
	await joiner.getByRole('link', { name: 'Send' }).click()
	const chooser = joiner.waitForEvent('filechooser')
	await joiner.getByRole('button', { name: 'Files' }).click()
	await (await chooser).setFiles({
		name: 'proof.bin',
		mimeType: 'application/octet-stream',
		buffer: file,
	})
	await joiner
		.getByRole('button', { name: /Web browser/ })
		.first()
		.click({ timeout: 60_000 })
	const cues = [
		paired,
		sound(joiner, 'send'),
		sound(host, 'incoming'),
		sound(joiner, 'done'),
	]
	await joiner.getByRole('button', { name: /^Send to / }).click()

	const offer = host.getByRole('dialog', { name: /wants to send you files/ })
	await expect(offer).toContainText('proof.bin', { timeout: 60_000 })
	const download = host.waitForEvent('download', { timeout: 90_000 })
	await offer.getByRole('button', { name: 'Accept' }).click()
	const received = await download
	expect(received.suggestedFilename()).toBe('proof.bin')
	const bytes = await readFile(await received.path())
	expect(
		bytes.equals(file),
		'the received bytes differ from the sent file'
	).toBe(true)
	// The sender's screen says how it ended; a failure prints what it showed instead.
	await expect(joiner.getByRole('main')).toContainText('Delivered', {
		timeout: 30_000,
	})
	await Promise.all(cues)
})

test('a browser link says served, and works until sharing stops (#585)', async ({
	browser,
}) => {
	const sender = await client(browser)
	await sender.getByRole('link', { name: 'Send' }).click()
	const file = randomBytes(64 * 1024)
	const chooser = sender.waitForEvent('filechooser')
	await sender.getByRole('button', { name: 'Send with a link' }).click()
	await (await chooser).setFiles({
		name: 'linked.bin',
		mimeType: 'application/octet-stream',
		buffer: file,
	})
	const link =
		(await sender
			.getByText(/^https:\/\/usewaft\.app\/receive#/)
			.textContent({ timeout: 60_000 })) ?? ''

	// The same link twice: the first download doesn't end it.
	for (const _ of [1, 2]) {
		const receiver = await client(browser)
		await receiver.goto(`/receive#${link.split('#')[1]}`)
		const download = receiver.waitForEvent('download', { timeout: 90_000 })
		await receiver
			.getByRole('button', { name: /^(Receive|Download|Accept)/ })
			.first()
			.click({ timeout: 60_000 })
		const bytes = await readFile(await (await download).path())
		expect(bytes.equals(file), 'the bytes differ from the shared file').toBe(
			true
		)
		await expect(sender.getByRole('main')).toContainText('Download served', {
			timeout: 30_000,
		})
		await expect(sender.getByText(link)).toBeVisible()
	}

	await sender.getByRole('button', { name: 'Stop sharing' }).click()
	await expect(sender.getByRole('button', { name: 'Send more' })).toBeVisible()
	await expect(sender.getByRole('main')).toContainText('Download served')
	await expect(sender.getByText(link)).toBeHidden()
	await sender.getByRole('link', { name: 'History' }).first().click()
	await expect(sender.getByRole('main')).toContainText('Download served')
})
