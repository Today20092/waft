// The UI's names for the generated core types. Inputs use the `_Deserialize`
// shape (what Rust accepts), outputs the `_Serialize` shape (what Rust sends).
export type {
	Accent,
	Access,
	ContactId,
	ContactKind,
	CoreError,
	Diagnostics,
	Direction,
	Discoverability,
	DownloadDir,
	IncomingOffer,
	InviteLink,
	ItemSource,
	ItemSummary,
	Method,
	MyDevice,
	NearbyUnavailable,
	Offer,
	OutboxId,
	OutboxState,
	PairRequestId,
	PairWaiting,
	Permission,
	ReceiveConflict,
	ReceiveSink,
	Recipient,
	RecipientState,
	Route,
	Theme,
	TransferChange,
	TransferEvent,
	TransferId,
	TransferOutcome,
	UpdateInfo,
	UsageReport,
} from './bindings'

import type {
	Contact_Serialize,
	CoreEvent_Serialize,
	ExternalItems_Serialize,
	HistoryEntry_Serialize,
	NearbyDevice_Serialize,
	OutboxEntry_Serialize,
	PairRequest_Serialize,
	Permissions_Serialize,
	Questions_Serialize,
	SendItem_Serialize,
	Settings_Serialize,
	SettingsPatch_Deserialize,
	TransferStatus_Serialize,
} from './bindings'

export type Contact = Contact_Serialize
export type CoreEvent = CoreEvent_Serialize
export type ExternalItems = ExternalItems_Serialize
export type HistoryEntry = HistoryEntry_Serialize
export type NearbyDevice = NearbyDevice_Serialize
export type OutboxEntry = OutboxEntry_Serialize
export type PairRequest = PairRequest_Serialize
export type Permissions = Permissions_Serialize
export type Questions = Questions_Serialize
export type SendItem = SendItem_Serialize
export type Settings = Settings_Serialize
export type SettingsPatch = SettingsPatch_Deserialize
export type TransferStatus = TransferStatus_Serialize
