/**
 * The Wi-Fi QR code text phone cameras join a network from (the ZXing
 * `WIFI:` format that Android and iPhone cameras read). `\ ; , : "` are
 * escaped with a backslash.
 */
export function wifiQr({
	ssid,
	password,
	wpa3Only,
}: {
	ssid: string
	password: string | null
	wpa3Only: boolean
}): string {
	const esc = (text: string) => text.replace(/[\\;,:"]/g, (c) => `\\${c}`)
	const security = password == null ? 'nopass' : wpa3Only ? 'SAE' : 'WPA'
	const pass = password == null ? '' : `P:${esc(password)};`
	return `WIFI:T:${security};S:${esc(ssid)};${pass};`
}
