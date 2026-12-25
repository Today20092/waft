// Sends the ideas board (issues with board labels and their 👍 count as votes; a "not doing"
// card carries the first line
// of its last comment as `reason`), stars, release downloads and release notes to
// api.usewaft.app, which serves usewaft.app/ideas and /stats, and the app's What's new sheet. GitHub rate-limits its API from Cloudflare's shared
// addresses, so the Worker doesn't read GitHub itself (docs/feedback.md).
// Only issues and comments by the team count: an issue's author can rename it and anyone
// can comment, and neither should put words on usewaft.app.
// Env: GH_TOKEN, REPO (owner/name), SYNC_SECRET. Without SYNC_SECRET (outside CI) it prints
// the JSON.
// Run by .github/workflows/board.yml.
const { GH_TOKEN, REPO, SYNC_SECRET } = process.env
const LABELS = ['heard', 'planned', 'building', 'done', 'not-doing']
const TEAM = ['OWNER', 'MEMBER', 'COLLABORATOR']
if (!SYNC_SECRET && process.env.CI) throw new Error('SYNC_SECRET is missing')

async function gh(path) {
	const items = []
	let url = `https://api.github.com/repos/${REPO}${path}`
	while (url) {
		const res = await fetch(url, {
			headers: {
				Authorization: `Bearer ${GH_TOKEN}`,
				Accept: 'application/vnd.github+json',
				'X-GitHub-Api-Version': '2022-11-28',
			},
		})
		if (!res.ok) throw new Error(`${url}: ${res.status} ${await res.text()}`)
		const page = await res.json()
		if (!Array.isArray(page)) return page
		items.push(...page)
		url = res.headers.get('link')?.match(/<([^>]+)>;\s*rel="next"/)?.[1]
	}
	return items
}

const byNumber = new Map()
for (const label of LABELS)
	for (const i of await gh(`/issues?state=all&per_page=100&labels=${label}`))
		if (!i.pull_request && TEAM.includes(i.author_association))
			byNumber.set(i.number, {
				number: i.number,
				title: i.title,
				state: i.state,
				votes: i.reactions?.['+1'] ?? 0,
				labels: i.labels.map((l) => ({ name: l.name })),
			})
const issues = [...byNumber.values()]
for (const issue of issues)
	if (issue.labels.some((l) => l.name === 'not-doing')) {
		const comments = await gh(`/issues/${issue.number}/comments?per_page=100`)
		const reason = comments
			.filter((c) => TEAM.includes(c.author_association))
			.at(-1)
			?.body?.split(/\r?\n/)[0]
			.trim()
		if (reason) issue.reason = reason
	}
const { stargazers_count: stars } = await gh('')
const releases = (await gh('/releases?per_page=100')).map((r) => ({
	version: r.tag_name.replace(/^v/, ''),
	published: r.published_at,
	prerelease: r.prerelease,
	// The app's What's new sheet reads these from api.usewaft.app/releases.
	body: r.body,
	assets: r.assets.map((a) => ({
		name: a.name,
		download_count: a.download_count,
	})),
}))
const body = JSON.stringify({ issues, stars, releases })

if (!SYNC_SECRET) console.log(body)
else {
	const res = await fetch('https://api.usewaft.app/github-data', {
		method: 'POST',
		headers: {
			Authorization: `Bearer ${SYNC_SECRET}`,
			'Content-Type': 'application/json',
		},
		body,
	})
	if (!res.ok)
		throw new Error(`api.usewaft.app: ${res.status} ${await res.text()}`)
	console.log(
		`Sent ${issues.length} board issues, ${stars} stars, ${releases.length} releases.`
	)
}
