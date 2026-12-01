import { en } from './en'

/** A message: plain text, or one/other forms picked by `count`. `{name}` is replaced by vars.name. */
export type Message = string | { one: string; other: string }
export type MessageKey = keyof typeof en
type Vars = Record<string, string | number>

const plural = new Intl.PluralRules('en')

/** Looks up `key` and fills in `{placeholders}`. English only for now. */
export function t(key: MessageKey, vars: Vars = {}): string {
	const message: Message = en[key]
	const text =
		typeof message === 'string'
			? message
			: plural.select(Number(vars.count ?? 0)) === 'one'
				? message.one
				: message.other
	return text.replace(/\{(\w+)\}/g, (match, name: string) =>
		name in vars ? String(vars[name]) : match
	)
}

/** Hook form, so components read like they will once more languages arrive. */
export function useTranslation() {
	return { t }
}
