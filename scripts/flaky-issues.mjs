#!/usr/bin/env node
// Opens or updates one GitHub issue per test that nextest marked FLAKY on main:
// it failed, then passed on a retry (.config/nextest.toml). Retries keep CI
// green; this keeps the flake in view until someone fixes it.
// Usage: node scripts/flaky-issues.mjs <junit.xml>   (needs GH_TOKEN; CI sets RUN_URL, OS)

import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const LABEL = 'flaky'

/** The `module::test` names of the test cases with a flaky failure or error. */
export function flakyTests(xml) {
	const names = []
	for (const chunk of xml.split('<testcase').slice(1)) {
		const body = chunk.split('</testcase>')[0]
		if (!/<flaky(Failure|Error)\b/.test(body)) continue
		const name = body.match(/\bname="([^"]*)"/)?.[1]
		if (name) names.push(name)
	}
	return [...new Set(names)]
}

export function title(test) {
	return `Flaky test: ${test}`
}

const gh = (...args) => execFileSync('gh', args, { encoding: 'utf8' }).trim()

function main() {
	const path = process.argv[2]
	if (!path || !existsSync(path)) {
		console.log(`no JUnit report at ${path}; nothing to report`)
		return
	}
	const tests = flakyTests(readFileSync(path, 'utf8'))
	if (tests.length === 0) return
	gh(
		'label',
		'create',
		LABEL,
		'--color',
		'd93f0b',
		'--description',
		'A test that failed, then passed on a retry',
		'--force'
	)
	const where = `${process.env.OS ?? 'CI'}, ${process.env.RUN_URL ?? 'a CI run'}`
	for (const test of tests) {
		const open = JSON.parse(
			gh(
				'issue',
				'list',
				'--label',
				LABEL,
				'--state',
				'open',
				'--search',
				`"${title(test)}" in:title`,
				'--json',
				'number,title'
			)
		).find((i) => i.title === title(test))
		if (open) {
			gh(
				'issue',
				'comment',
				String(open.number),
				'--body',
				`Flaky again: ${where}`
			)
		} else {
			const body = [
				`\`${test}\` failed, then passed on a retry: ${where}.`,
				'',
				"Open the run, find the test's first try, and read its timeout message: it prints the core's state and the events seen while it waited. Fix the cause (a wait on a fixed sleep, or a race in the core), then close this issue.",
			].join('\n')
			gh(
				'issue',
				'create',
				'--title',
				title(test),
				'--label',
				LABEL,
				'--body',
				body
			)
		}
		console.log(`reported ${test}`)
	}
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main()
