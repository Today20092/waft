import { IS_MOBILE, IS_TAURI } from '@/lib/platform'

/** Only the phone apps scan: a computer's camera is awkward to point at a screen. */
export const CAN_SCAN = IS_TAURI && IS_MOBILE

/** The frame is read at this size at most: plenty for a code that fills the square, quick on a slow phone. */
const FRAME = 640
const EVERY_MS = 150

/**
 * Shows the back camera in `video` and calls `onText` with the text of each QR
 * code it sees, several times a second while one is in view. Everything stays on the
 * device. Rejects when the camera can't be used; aborting `signal` turns it off.
 */
export async function scanCamera(
	video: HTMLVideoElement,
	onText: (text: string) => void,
	signal: AbortSignal
): Promise<void> {
	const [{ decodeQR }, stream] = await Promise.all([
		import('qr/decode.js'),
		navigator.mediaDevices.getUserMedia({
			video: {
				facingMode: 'environment',
				width: { ideal: 1280 },
				height: { ideal: 720 },
			},
		}),
	])
	let timer: ReturnType<typeof setInterval> | undefined
	const stop = () => {
		clearInterval(timer)
		for (const track of stream.getTracks()) track.stop()
		video.srcObject = null
	}
	// Closed while the phone was still asking for permission.
	if (signal.aborted) return stop()
	signal.addEventListener('abort', stop, { once: true })

	video.srcObject = stream
	try {
		await video.play()
	} catch (error) {
		// Closing the sheet interrupts play(); that isn't a camera problem.
		if (signal.aborted) return
		stop()
		throw error
	}
	if (signal.aborted) return

	const canvas = document.createElement('canvas')
	const context = canvas.getContext('2d', { willReadFrequently: true })
	timer = setInterval(() => {
		// The middle square, which is what the sheet shows.
		const side = Math.min(video.videoWidth, video.videoHeight)
		if (!context || !side) return
		const size = Math.min(side, FRAME)
		canvas.width = size
		canvas.height = size
		const x = (video.videoWidth - side) / 2
		const y = (video.videoHeight - side) / 2
		context.drawImage(video, x, y, side, side, 0, 0, size, size)
		let text: string
		try {
			text = decodeQR(context.getImageData(0, 0, size, size))
		} catch {
			return // No code in this frame.
		}
		onText(text)
	}, EVERY_MS)
}
