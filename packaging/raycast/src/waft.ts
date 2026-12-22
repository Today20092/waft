import { execFile } from 'node:child_process'
import { join } from 'node:path'

// Waft's command-line tool: docs/command-line.md in Waft's repository.

export type Device = {
	id: string
	name: string
	kind: 'myDevice' | 'person'
	online: boolean
}

type Reply = {
	devices?: Device[]
	sent?: { to: Device; queued: boolean }
	error?: { code: string; message: string }
}

/** Why Waft didn't do it: one of its own codes, or one of ours
 * (`notInstalled`, `tooOld`). */
export class Refused extends Error {
	constructor(
		readonly code: string,
		message = ''
	) {
		super(message)
	}

	static from(error: unknown) {
		return error instanceof Refused
			? error
			: new Refused('failed', String(error))
	}
}

/** Waft's answer to a command. Throws a `Refused` when it says no. */
export async function ask(app: string, [command, ...args]: string[]) {
	// An older Waft would only open its window.
	if (!(await hasTool(app))) throw new Refused('tooOld')
	// `--json` goes first: what follows `--` is files.
	const { stdout, failed } = await run(join(app, 'Contents/MacOS/waft'), [
		command,
		'--json',
		...args,
	])
	const reply = parse(stdout)
	if (!reply) throw new Refused('failed', failed?.message)
	if (reply.error) throw new Refused(reply.error.code, reply.error.message)
	return reply
}

/** 0.16.2 is the last version without the tool. */
async function hasTool(app: string) {
	const { stdout } = await run('/usr/bin/plutil', [
		'-extract',
		'CFBundleShortVersionString',
		'raw',
		join(app, 'Contents/Info.plist'),
	])
	return isAfter(stdout.trim(), '0.16.2')
}

export const isAfter = (version: string, other: string) =>
	version.localeCompare(other, 'en', { numeric: true }) > 0

/** An exit code other than 0 can still come with an answer. */
const run = (program: string, args: string[]) =>
	new Promise<{ stdout: string; failed: Error | null }>((resolve) =>
		execFile(program, args, (failed, stdout) => resolve({ stdout, failed }))
	)

/** The answer among what the tool printed, or null if there is none. */
export function parse(stdout: string): Reply | null {
	for (const line of stdout.split('\n')) {
		if (!line.startsWith('{')) continue
		try {
			return JSON.parse(line)
		} catch {
			// Not the answer: something else it printed.
		}
	}
	return null
}

export const sentMessage = (name: string, queued: boolean) =>
	queued ? `Sends when ${name} is online` : `Sending to ${name}`
