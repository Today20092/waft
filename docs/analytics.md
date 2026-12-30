# Website analytics and search

How usewaft.app counts visits and how search engines find it. The privacy policy (`site/src/pages/privacy.md`, "This website") promises what is counted; keep this guide and that section in step.

## Visit counts: Cloudflare Web Analytics

- **Property:** the `usewaft.app` site in Cloudflare Web Analytics, on the account in `site/wrangler.jsonc`. Cookieless page loads, paths and referrers.
- **Who adds the script:** the site itself, in `site/src/layouts/BaseLayout.astro`. Every Astro page gets it; nothing else does.
- **Automatic setup is off, on purpose.** Cloudflare's automatic injection reaches every HTML response, including the web app's (`/receive`, `/pair` and so on), and the free plan allows one rule, too few to exclude them. Leave `auto_install` off and the property's single rule paused, or the web app gets counted and the site pages load the script twice.
- **Not counted:** the web app (`/receive`, `/pair` and the other addresses in `site/scripts/app-pages.json`), which `site/scripts/assemble.mjs` copies in without the layout. Pairing and request links keep their secret after `#`, which no request carries, but the web app is still kept out of the count.
- **Reports:** Cloudflare dashboard → Analytics & Logs → Web Analytics → usewaft.app.
- **Check after a change:** fetch a page with a browser user agent and count `cloudflareinsights` in the HTML: one on site pages, none on `/receive` and `/pair`.

## Search

- **Google Search Console:** the domain property `usewaft.app`, verified by a DNS TXT record (`google-site-verification=…`). Keep that record, or the property loses verification. The sitemap `https://usewaft.app/sitemap-index.xml` is submitted there.
- **Bing Webmaster Tools:** not set up yet; it can import the site from Search Console.
- **`site/public/robots.txt`:** allows everything except `/pair` and `/request` and points to the sitemap. Cloudflare adds its content-signals comments above it.
- **`site/public/llms.txt`:** a short description of Waft and its main pages for AI assistants ([llmstxt.org](https://llmstxt.org)). Update it when a page is added or Waft gains a platform.
- **Structured data:** the home page carries a `SoftwareApplication` JSON-LD block (`site/src/pages/index.astro`). Check it with Google's Rich Results Test after editing it.
- **`www.usewaft.app`:** a Cloudflare redirect rule sends it to `https://usewaft.app` (301), through a proxied placeholder DNS record.
