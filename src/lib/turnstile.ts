// Cloudflare Turnstile, loaded only when a browser form needs it.

type Turnstile = {
	render(
		element: HTMLElement,
		options: {
			sitekey: string
			callback: (token: string) => void
			'expired-callback'?: () => void
			'error-callback'?: () => void
		}
	): string
	remove(id: string): void
}

const SCRIPT =
	'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit'

let loading: Promise<Turnstile> | undefined

export function loadTurnstile(): Promise<Turnstile> {
	loading ??= new Promise<Turnstile>((resolve, reject) => {
		const script = document.createElement('script')
		script.src = SCRIPT
		script.async = true
		script.onload = () => {
			const api = (window as Window & { turnstile?: Turnstile }).turnstile
			if (api) resolve(api)
			else reject(new Error('turnstile missing'))
		}
		script.onerror = () => {
			loading = undefined
			reject(new Error('turnstile failed to load'))
		}
		document.head.append(script)
	})
	return loading
}
