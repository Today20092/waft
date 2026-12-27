# Where Waft and PeerDrop can find users and stars (2026-12-26)

Read = seen on the linked page or through `gh`. Second-hand = search summary of other people's pages. Inferred = my judgement.

## Recommendation (inferred)

1. **Now:** submit Waft and PeerDrop to **awesome-iroh**. No star or age rule, right audience, but new entries wait: PRs from late November are still open.
2. **Now:** add Waft to **AlternativeTo** by hand, and send one human-written project update to **This Week in Rust** (PeerDrop fits best).
3. **This week or next:** one **r/selfhosted** new-project megathread post, written by hand, saying how AI was used. Confirm the rule in the sidebar first.
4. **Later:** **Show HN** once the account has real HN history and you can write the post yourself.
5. **Later:** awesome-rust at 50 stars or 2,000 downloads; awesome-selfhosted about April 2027 at the earliest, and only if it fits.
6. **Skip:** awesome-tauri (closed to apps), IzzyOnDroid (rejects AI-written code), r/opensource (reported ban). F-Droid: wait.

## The repos (read via `gh`)

- Waft: created 2026-12-01, 1 star, first release listed 2026-12-02 (v0.8.0-rc.1), latest v0.18.0 (2026-12-26), **not** flagged pre-release.
- PeerDrop: created 2026-12-13, 0 stars, v0.1.0 (2026-12-25), no `peerdrop` crate on crates.io.
- Visitors in the last 14 days (GitHub traffic, 2026-12-26): Waft 62, PeerDrop 11. The gap is visitors, not page setup: both have an About text, topics, a social preview and ready-made downloads.
- Waft: 318 of 633 commits in the local checkout carry a Claude co-author line. This decides several channels.

## Channels

| Channel                            | Fits           | Qualifies today?                                       | Rule                                                                                                                                          | Source                                                                                                                                                                                                                           |
| ---------------------------------- | -------------- | ------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Show HN                            | Waft, PeerDrop | Depends on the HN account. New accounts are restricted | "temporarily restricting Show HNs"; must be usable, worked on by you; no asking friends to upvote or comment (read)                           | [showlim](https://news.ycombinator.com/showlim), [rules](https://news.ycombinator.com/showhn.html)                                                                                                                               |
| HN text                            | both           | Only if hand-written                                   | "Don't post generated text or AI-edited text"; "Don't solicit upvotes" (read)                                                                 | [guidelines](https://news.ycombinator.com/newsguidelines.html)                                                                                                                                                                   |
| r/selfhosted                       | Waft           | Probably, megathread only (second-hand)                | Projects under 3 months go in a weekly new-project megathread with an AI-involvement line. **Unverified**                                     | [third-party summary](https://github.com/FindMalek/lodesong/issues/549)                                                                                                                                                          |
| r/opensource                       | -              | No (second-hand)                                       | Reported: AI-built software banned; project 1+ year, 3+ collaborators. **Unverified**                                                         | [IRC Junkie](https://www.irc-junkie.org/goodbye-to-vibe-coding-with-ai-in-free-software-the-restrictive-regulations-of-r-opensource-that-divide-reddit-and-spark-controversy/)                                                   |
| r/rust, r/androidapps, r/fossdroid | ?              | Unknown                                                | **Unverified**: Reddit blocked the rules pages                                                                                                | -                                                                                                                                                                                                                                |
| awesome-iroh                       | both           | Yes. Neither listed                                    | No star or age bar; one line, alphabetical (read)                                                                                             | [contributing](https://github.com/n0-computer/awesome-iroh/blob/HEAD/contributing.md)                                                                                                                                            |
| awesome-tauri                      | Waft           | No. Not listed                                         | "Application submissions are not accepted anymore!" (read)                                                                                    | [contributing](https://github.com/tauri-apps/awesome-tauri/blob/HEAD/.github/contributing.md)                                                                                                                                    |
| awesome-rust                       | both           | No. Not listed                                         | More than 50 stars or 2,000 crate downloads, or an equal metric (read)                                                                        | [CONTRIBUTING](https://github.com/rust-unofficial/awesome-rust/blob/HEAD/CONTRIBUTING.md)                                                                                                                                        |
| awesome-selfhosted                 | Waft, weak fit | No. Not listed                                         | First release over 4 months old; a person must write the entry and the PR, LLM contributions mean a ban (read)                                | [CONTRIBUTING](https://github.com/awesome-selfhosted/awesome-selfhosted-data/blob/HEAD/CONTRIBUTING.md), [PR template](https://github.com/awesome-selfhosted/awesome-selfhosted-data/blob/HEAD/.github/PULL_REQUEST_TEMPLATE.md) |
| This Week in Rust                  | PeerDrop, Waft | Yes, at editors' choice. Neither found                 | PR to the draft; no LLM-written articles; no stated rule against AI-written code (read)                                                       | [README](https://github.com/rust-lang/this-week-in-rust#readme)                                                                                                                                                                  |
| AlternativeTo                      | Waft           | Probably. Listing **unverified** (403)                 | Sign up, "Suggest new application", moderated (second-hand)                                                                                   | [FAQ](https://alternativeto.net/faq)                                                                                                                                                                                             |
| IzzyOnDroid                        | Waft           | No                                                     | "strongly opposed" to apps made partly with generative AI; 30 MB per APK (Waft's is 40 MB) (read)                                             | [policy](https://izzyondroid.org/docs/general/AppInclusionPolicy/)                                                                                                                                                               |
| F-Droid                            | Waft           | No                                                     | No Firebase or Play Services (Waft uses both for push); about 6 months of public development, with exceptions; no AI rule on that page (read) | [policy](https://f-droid.org/docs/Inclusion_Policy/)                                                                                                                                                                             |
| iroh's website                     | both           | Unknown                                                | Home page does not mention either; I found no submission rule                                                                                 | [iroh.computer](https://www.iroh.computer/)                                                                                                                                                                                      |

## What drives stars (evidence)

- Hacker News: 138 launches, average +121 stars in 24 h and +289 in a week. The median is "much lower" and not given. 12-17 UTC did best. The "Show HN" label showed no significant advantage. AI tools only, one author, observational ([preprint](https://arxiv.org/html/2511.04453v1), read).
- Bought stars: short boost under two months, then a liability ([StarScout study](https://arxiv.org/html/2412.13459v2), second-hand).

## Do not

- Buy, swap or bot stars. GitHub bans "rank abuse, such as automated starring", fake accounts, and rewarded inauthentic activity ([policy](https://docs.github.com/en/site-policy/acceptable-use-policies/github-acceptable-use-policies), read).
- Ask friends to upvote or comment on HN.
- Let an agent write the HN post, the awesome-selfhosted entry or the TWiR article.
- Hide the AI involvement.
- Create a new HN account to get round the limit.

## Not verified

- Live rules for all five subreddits.
- The HN account's age and karma, and the cut-off for the Show HN limit (not published on the page).
- AlternativeTo listing and current form.
- Whether either app is on F-Droid or IzzyOnDroid (not searched; both rule it out today).
- PeerDrop's share of AI-written commits (not counted).
