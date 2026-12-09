// @vitest-environment node
import { expect, test } from 'vitest'
import { flakyTests, title } from './flaky-issues.mjs'

const report = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="3">
  <testsuite name="waft-core" tests="3">
    <testcase name="tests_network::steady" classname="waft-core" time="1.0"></testcase>
    <testcase name="tests_network::wobbly" classname="waft-core" time="9.0">
      <flakyFailure type="test failure" message="state in time">x</flakyFailure>
    </testcase>
    <testcase name="tests_network::broken" classname="waft-core" time="60.0">
      <failure type="test failure">y</failure>
    </testcase>
    <testcase name="outbox::tests::odd" classname="waft-core" time="2.0">
      <flakyError type="test error">z</flakyError>
      <flakyError type="test error">z</flakyError>
    </testcase>
  </testsuite>
</testsuites>`

test('finds only tests that failed and then passed on a retry', () => {
	expect(flakyTests(report)).toEqual([
		'tests_network::wobbly',
		'outbox::tests::odd',
	])
})

test('a report with no flaky tests gives none', () => {
	expect(flakyTests('<testsuites></testsuites>')).toEqual([])
})

test('one issue title per test', () => {
	expect(title('tests_network::wobbly')).toBe(
		'Flaky test: tests_network::wobbly'
	)
})
