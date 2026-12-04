export const site = {
	name: 'Waft',
	url: 'https://usewaft.app',
	// docs/brand/BRAND.md, Positioning.
	tagline:
		'Send files to your devices and the people near you. Directly, privately, no account.',
	repo: 'https://github.com/Today20092/waft',
	releases: 'https://github.com/Today20092/waft/releases',
	contact: 'https://github.com/Today20092/waft/issues',
	// services/api; the Turnstile widget only runs on usewaft.app.
	feedbackApi: 'https://api.usewaft.app/feedback',
	turnstileSiteKey: '0x4AAAAAAGfHEy8P0kWMy6xW',
	// services/api: the ideas board and the public numbers come from here.
	api: 'https://api.usewaft.app',
	// Planned, with a tracking issue. Remove an item when it ships.
	comingNext: [
		{
			title: 'Google Play',
			detail: 'Waft in the Play Store, with automatic updates.',
			issue: 17,
		},
		{
			title: 'iPhone and iPad',
			detail: 'After Windows, Android and the web version.',
			issue: 30,
		},
	],
}
