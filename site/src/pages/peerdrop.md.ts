import source from './peerdrop.md?raw'

// /peerdrop.md: the page's own text, for agents.
export const GET = () => {
	const title = source.match(/^title: (.+)$/m)?.[1]
	const body = source.replace(/^---[\s\S]*?\n---\n/, '')
	return new Response(
		`# ${title}\n${body}`.replaceAll('](/', '](https://usewaft.app/')
	)
}
