// The UI's only entry point to the core. Screens import from '@/core'.
export {
	describeError,
	errorMessage,
	type WaftClient,
	WaftError,
} from './client'
export {
	answer,
	type IncomingOffer,
	type NearbyUnavailable,
	type PairRequest,
	type PromptEvent,
	type ReceiveConflict,
	useNearbyUnavailable,
	usePrompts,
} from './prompts'
export {
	CoreProvider,
	useClient,
	useContacts,
	useCoreEvents,
	useHistory,
	useMyDevice,
	useNearby,
	useOutbox,
	useSettings,
} from './react'
export {
	applyTransferEvent,
	recipientKey,
	TransfersProvider,
	type TransferView,
	useTransfer,
	useTransfers,
} from './transfers'
export type * from './types'
