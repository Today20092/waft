// The UI's only entry point to the core. Screens import from '@/core'.
export { onDeviceKeyNotSaved } from './browser-host'
export {
	describeError,
	errorMessage,
	type WaftClient,
	WaftError,
} from './client'
export { usePermissions } from './permissions'
export {
	useConflicts,
	useOffers,
	usePairWaiting,
	usePrompts,
} from './prompts'
export {
	CoreProvider,
	useClient,
	useContacts,
	useCoreEvents,
	useDropFolderPending,
	useDropFolders,
	useHistory,
	useHolding,
	useMyDevice,
	useNearby,
	useNearbyUnavailable,
	useOutbox,
	usePlaced,
	useSettings,
	useUpdate,
} from './react'
export {
	applyProgress,
	applySnapshot,
	recipientKey,
	type Transfers,
	TransfersProvider,
	type TransferView,
	useTransfer,
	useTransfers,
} from './transfers'
export type * from './types'
