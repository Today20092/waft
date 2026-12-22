import { useEffect, useState } from 'react'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { SteadyLabel } from '@/components/ui/steady-label'
import { errorMessage, type FirewallBlock, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { RELAY_LABEL_AFTER_MS } from '@/lib/format'

/**
 * Why a send that stays on the relay is slow, and what to try. Mount it while a
 * send is on the relay: it stays quiet until the route has had time to change.
 */
export function RelayHint() {
	const { t } = useTranslation()
	const client = useClient()
	// Unset until the hint is due.
	const [firewall, setFirewall] = useState<FirewallBlock | 'allowed'>()
	const [busy, setBusy] = useState(false)
	const [problem, setProblem] = useState('')

	useEffect(() => {
		let live = true
		const timer = setTimeout(async () => {
			// If the check fails, the plain hint still helps.
			const block = await client.firewallBlocksWaft().catch(() => 'no' as const)
			if (live) setFirewall(block)
		}, RELAY_LABEL_AFTER_MS)
		return () => {
			live = false
			clearTimeout(timer)
		}
	}, [client])

	const fix = async () => {
		if (busy) return
		setBusy(true)
		setProblem('')
		// Saying no to the Windows prompt rejects; either way, ask the firewall.
		await client.allowThroughFirewall().catch(() => {})
		const block = await client
			.firewallBlocksWaft()
			.catch(() => 'fixable' as const)
		setFirewall(block === 'no' ? 'allowed' : block)
		if (block === 'fixable') setProblem(t('relayHint.stillBlocked'))
		setBusy(false)
	}

	if (!firewall) return null
	if (firewall === 'allowed')
		return (
			<StatusNotice tone="success" title={t('relayHint.allowedTitle')}>
				{t('relayHint.allowedBody')}
			</StatusNotice>
		)
	if (firewall === 'no')
		return (
			<StatusNotice tone="info" title={t('relayHint.title')}>
				{t('relayHint.body')}
			</StatusNotice>
		)
	// Fix never opens a public network, so it can't help there.
	const fixable = firewall === 'fixable'
	return (
		<StatusNotice
			tone="warning"
			title={t(fixable ? 'relayHint.blockedTitle' : 'relayHint.publicTitle')}
		>
			<p>{t(fixable ? 'relayHint.blockedBody' : 'relayHint.publicBody')}</p>
			<div className="flex flex-wrap gap-2">
				{fixable && (
					// Not `loading`: a disabled button loses keyboard focus.
					<Button aria-disabled={busy} onClick={() => void fix()}>
						<SteadyLabel reserve={[t('relayHint.fix'), t('relayHint.fixing')]}>
							{t(busy ? 'relayHint.fixing' : 'relayHint.fix')}
						</SteadyLabel>
					</Button>
				)}
				<Button
					variant="outline"
					onClick={() =>
						void client
							.openFirewallSettings()
							.catch((error) => setProblem(errorMessage(error)))
					}
				>
					{t('relayHint.settings')}
				</Button>
			</div>
			{problem && <p className="text-foreground">{problem}</p>}
		</StatusNotice>
	)
}
