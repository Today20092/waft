// The UI's names for the generated core types. Inputs use the `_Deserialize`
// shape (what Rust accepts), outputs the `_Serialize` shape (what Rust sends).
export type {
	Contact,
	ContactId,
	ContactKind,
	CoreError,
	Direction,
	Discoverability,
	DownloadDir,
	InviteLink,
	ItemSource,
	ItemSummary,
	MyDevice,
	NearbyDevice,
	Offer,
	OutboxEntry,
	OutboxId,
	OutboxState,
	ReceiveSink,
	Recipient,
	RecipientState,
	Route,
	SendItem,
	Theme,
	TransferChange,
	TransferEvent,
	TransferId,
	TransferOutcome,
} from './bindings'

import type {
	CoreEvent_Serialize,
	HistoryEntry_Serialize,
	Settings_Serialize,
	SettingsPatch_Deserialize,
} from './bindings'

export type CoreEvent = CoreEvent_Serialize
export type HistoryEntry = HistoryEntry_Serialize
export type Settings = Settings_Serialize
export type SettingsPatch = SettingsPatch_Deserialize
