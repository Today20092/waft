import { expect, type Page, test } from '@playwright/test'

// Back in the real app, with only Tauri's bridge to the core faked: jsdom drops
// some of a browser's history moves. The core's side is `core-update` events.
declare global {
	interface Window {
		isTauri: boolean
		__TAURI_INTERNALS__: unknown
		__TAURI_EVENT_PLUGIN_INTERNALS__: {
			unregisterListener: (event: string, eventId: number) => void
		}
		tell: (event: string, payload: unknown) => void
		share: (name: string) => void
	}
}

// A phone, where a share comes from another app.
test.use({
	viewport: { width: 390, height: 844 },
	userAgent:
		'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36',
})

test.beforeEach(async ({ page }) => {
	await page.addInitScript(() => {
		const callbacks = new Map<number, (event: unknown) => void>()
		const listeners = new Map<string, number[]>()
		let shared: unknown[] = []
		const answers: Record<string, () => unknown> = {
			get_settings: () => ({
				downloadDir: { kind: 'default' },
				theme: 'light',
				accent: 'periwinkle',
				deviceName: 'Phone',
				discoverability: 'everyone',
				usageCounts: false,
				setupDone: true,
				relays: [],
			}),
			my_device: () => ({ id: 'me', name: 'Phone' }),
			questions: () => ({ offers: [], pairRequests: [], conflicts: [] }),
			holding: () => ({ available: false, items: [] }),
			take_external_items: () => shared.splice(0),
			firewall_blocks_waft: () => 'no',
		}
		// Everything else is a list the screens can show empty, or an answer they can lack.
		const lists = /^(list_|drop_folder|my_devices|app_tokens)/
		window.isTauri = true
		window.__TAURI_INTERNALS__ = {
			metadata: {
				currentWindow: { label: 'main' },
				currentWebview: { label: 'main', windowLabel: 'main' },
			},
			transformCallback: (callback: (event: unknown) => void) => {
				callbacks.set(callbacks.size + 1, callback)
				return callbacks.size
			},
			invoke: async (
				command: string,
				args: { event: string; handler: number }
			) => {
				if (command === 'plugin:event|listen') {
					const known = listeners.get(args.event) ?? []
					listeners.set(args.event, [...known, args.handler])
					return args.handler
				}
				return answers[command]?.() ?? (lists.test(command) ? [] : null)
			},
		}
		window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
			unregisterListener: (event: string, id: number) =>
				listeners.set(
					event,
					(listeners.get(event) ?? []).filter((l) => l !== id)
				),
		}
		window.tell = (event, payload) => {
			for (const id of listeners.get(event) ?? [])
				callbacks.get(id)?.({ event, id, payload })
		}
		window.share = (name) => {
			const source = { kind: 'path', path: name }
			const items = [{ name, size: 1, files: null, source }]
			shared = [{ items, to: null, unreadable: 0 }]
			window.tell('external-items-waiting', null)
		}
	})
	await page.goto('/')
	await expect(page.getByRole('button', { name: 'Settings' })).toBeVisible()
})

const question = (page: Page) =>
	page.getByRole('dialog', { name: 'Sam wants to send you files' })
const ask = async (page: Page) => {
	await page.evaluate(() =>
		window.tell('core-update', {
			kind: 'questions',
			data: {
				offers: [
					{
						id: 'one',
						from: 'sam',
						items: [{ name: 'one.txt', size: 1 }],
						sender: { name: 'Sam', photo: null, face: null, app: null },
						insteadOf: null,
						dropFolder: null,
						declined: false,
					},
				],
				pairRequests: [],
				conflicts: [],
			},
		})
	)
	await expect(question(page)).toBeVisible()
}
let serial = 0
/** A tapped notification opens a page, whatever is on the screen. */
const tapped = async (page: Page, name: 'history' | 'people') => {
	await page.evaluate((payload) => window.tell('external-link', payload), {
		url: `waft://${name}`,
		serial: ++serial,
	})
	await at(page, name === 'people' ? '/contacts' : '/history')
}
const at = (page: Page, path: string) =>
	expect.poll(() => new URL(page.url()).pathname).toBe(path)
/** Once any history move the app is still making has landed. */
const back = async (page: Page) => {
	await page.waitForTimeout(400)
	await page.evaluate(() => history.back())
	await page.waitForTimeout(400)
}
const openSettings = async (page: Page) => {
	await page.getByRole('button', { name: 'Settings' }).click()
	await at(page, '/settings')
}
const openFeedback = async (page: Page) => {
	await page.getByRole('heading', { name: 'Help & feedback' }).click()
	await page.getByRole('button', { name: /^Send feedback/ }).click()
	const feedback = page.getByRole('dialog', { name: 'Send feedback' })
	await expect(feedback).toBeVisible()
	return feedback
}

test('Back closes the question first when a page opened under it', async ({
	page,
}) => {
	await openSettings(page)
	await ask(page)
	await tapped(page, 'history')
	await expect(question(page)).toBeVisible()

	await back(page)
	await expect(question(page)).toBeHidden()
	await at(page, '/history')
	await back(page)
	await at(page, '/settings')
	await back(page)
	await at(page, '/')
})

// History moves on before the screen does; on a slow phone, by long enough to press Back.
const backBeforeShown = async (page: Page) => {
	await page.waitForTimeout(400)
	await page.evaluate(async () => {
		window.tell('external-link', { url: 'waft://history', serial: 99 })
		while (location.pathname !== '/history')
			await new Promise((next) => setTimeout(next))
		if (history.state.waftSheet)
			throw new Error('too late: it is on the screen')
		history.back()
	})
}
test('Back closes the question when the page under it is not on the screen yet', async ({
	page,
}) => {
	await openSettings(page)
	await ask(page)
	await backBeforeShown(page)
	await expect(question(page)).toBeHidden()
	await at(page, '/settings')
	await back(page)
	await at(page, '/')
})

test('the same with another sheet waiting behind: only the question closes', async ({
	page,
}) => {
	await openSettings(page)
	const feedback = await openFeedback(page)
	await ask(page)
	await expect(feedback).toBeHidden()
	await backBeforeShown(page)
	await expect(question(page)).toBeHidden()
	await expect(feedback).toBeVisible()
	await at(page, '/settings')
	await back(page)
	await expect(feedback).toBeHidden()
	await at(page, '/settings')
	await back(page)
	await at(page, '/')
})

test('two pages opened under it: still one Back for each', async ({ page }) => {
	await openSettings(page)
	await ask(page)
	await tapped(page, 'history')
	await tapped(page, 'people')

	await back(page)
	await expect(question(page)).toBeHidden()
	await at(page, '/contacts')
	for (const path of ['/history', '/settings', '/']) {
		await back(page)
		await at(page, path)
	}
})

// These pages replace their own entry as they open, to use the link once.
for (const [url, path, sheet] of [
	['waft://receive#blobabc', '/receive', null],
	['waft://request#abc', '/', 'Send to Whoever sent the link'],
] as const)
	test(`a link opened ${path} under it: one Back for each`, async ({
		page,
	}) => {
		await openSettings(page)
		await ask(page)
		await page.evaluate((url) => window.tell('external-link', { url }), url)
		await at(page, path)
		// The link is used, and the question is on top again.
		await expect
			.poll(() => page.evaluate(() => history.state))
			.toMatchObject({ usr: null, waftSheet: 1 })

		await back(page)
		await expect(question(page)).toBeHidden()
		if (sheet) {
			await expect(page.getByRole('dialog', { name: sheet })).toBeVisible()
			await back(page)
			await expect(page.getByRole('dialog')).toBeHidden()
		}
		await at(page, path)
		await back(page)
		await at(page, '/settings')
	})

test('two sheets: one Back for each, then the old page', async ({ page }) => {
	await openSettings(page)
	const feedback = await openFeedback(page)
	await ask(page)
	await expect(feedback).toBeHidden()
	await tapped(page, 'history')

	await back(page)
	await expect(question(page)).toBeHidden()
	await expect(feedback).toBeVisible()
	await back(page)
	await expect(feedback).toBeHidden()
	await at(page, '/history')
	await back(page)
	await at(page, '/settings')
	await back(page)
	await at(page, '/')
})

test('no sheet: Back and Forward go page by page', async ({ page }) => {
	await openSettings(page)
	await tapped(page, 'history')
	await back(page)
	await at(page, '/settings')
	await page.evaluate(() => history.forward())
	await at(page, '/history')
	await back(page)
	await at(page, '/settings')
	await back(page)
	await at(page, '/')
})

for (const from of ['Send', 'Settings'])
	test(`a share that comes while a question is open on ${from} keeps it`, async ({
		page,
	}) => {
		if (from === 'Settings') await openSettings(page)
		await ask(page)
		await page.waitForTimeout(400)
		await page.evaluate(() => window.share('beach.jpg'))
		await at(page, '/')
		await page.waitForTimeout(400)
		await expect(question(page)).toBeVisible()

		await back(page)
		await expect(question(page)).toBeHidden()
		await expect(
			page.getByRole('heading', { name: 'Send to who?' })
		).toBeVisible()
		// Nothing behind it, so the next Back returns to the app it came from.
		expect(
			await page.evaluate(
				() =>
					(window as unknown as { navigation: { canGoBack: boolean } })
						.navigation.canGoBack
			)
		).toBe(false)
	})
