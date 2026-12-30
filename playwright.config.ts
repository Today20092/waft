import { defineConfig } from '@playwright/test'

// End-to-end proof for UI and transfer changes (.claude/skills/run-waft/SKILL.md).
//   pnpm e2e:gallery   every /__ux state, light and dark, phone and desktop
//   pnpm e2e:transfer  two browser clients pair and send (needs public/wasm)
// E2E_PORT: another worktree may already hold the default.
const port = Number(process.env.E2E_PORT) || 4317

export default defineConfig({
	testDir: 'e2e',
	outputDir: 'test-results',
	fullyParallel: true,
	forbidOnly: !!process.env.CI,
	reporter: process.env.CI ? [['list'], ['github']] : 'list',
	use: { baseURL: `http://localhost:${port}`, trace: 'retain-on-failure' },
	// The dev server, not a build: the gallery route exists only in dev.
	webServer: {
		command: `pnpm exec vite --port ${port} --strictPort`,
		url: `http://localhost:${port}`,
		// Never reuse: a server on this port may serve another worktree's code.
		reuseExistingServer: false,
	},
	projects: [
		{ name: 'gallery', testMatch: ['gallery.spec.ts', 'back.spec.ts'] },
		{
			name: 'firefox',
			retries: process.env.CI ? 1 : 0,
			testMatch: 'peerdrop.spec.ts',
			use: { browserName: 'firefox' },
		},
		// One retry in CI: the test crosses n0's public relay, which can blip.
		{
			name: 'transfer',
			testMatch: ['transfer.spec.ts', 'peerdrop.spec.ts', 'appearance.spec.ts'],
			retries: process.env.CI ? 1 : 0,
		},
	],
})
