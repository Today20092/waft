// The UI's names for the generated core types. Inputs use the `_Deserialize`
// shape (what Rust accepts), outputs the `_Serialize` shape (what Rust sends).
export type {
	Accent,
	AcceptedDropFolder,
	Access,
	ContactId,
	ContactKind,
	CoreError,
	Delivery,
	Diagnostics,
	Direction,
	Discoverability,
	DownloadDir,
	FirewallBlock,
	HandOver,
	HeldFor,
	HeldSend,
	IncomingOffer,
	InviteLink,
	ItemSource,
	ItemSummary,
	Method,
	MyDevice,
	MyDeviceRequest,
	NearbyUnavailable,
	Offer,
	OutboxId,
	OutboxState,
	PairRequestId,
	PairWaiting,
	PendingDropFile,
	Permission,
	Place,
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
	WakeStage,
} from './bindings'

import type {
	AppToken_Serialize,
	Contact_Serialize,
	CoreEvent_Serialize,
	DeviceKind_Serialize,
	DropFolder_Serialize,
	ExternalItems_Serialize,
	HistoryEntry_Serialize,
	Holding_Serialize,
	Hotspot_Serialize,
	NearbyDevice_Serialize,
	NewAppToken_Serialize,
	OutboxEntry_Serialize,
	PairRequest_Serialize,
	Permissions_Serialize,
	Placed_Serialize,
	Questions_Serialize,
	RecipientResult_Serialize,
	SendItem_Serialize,
	Settings_Serialize,
	SettingsPatch_Deserialize,
	SharedDevice_Serialize,
	TransferStatus_Serialize,
} from './bindings'

export type Contact = Contact_Serialize
export type CoreEvent = CoreEvent_Serialize
export type DeviceKind = DeviceKind_Serialize
export type AppToken = AppToken_Serialize
export type NewAppToken = NewAppToken_Serialize
export type DropFolder = DropFolder_Serialize
export type SharedDevice = SharedDevice_Serialize
export type ExternalItems = ExternalItems_Serialize
export type HistoryEntry = HistoryEntry_Serialize
export type Holding = Holding_Serialize
export type Hotspot = Hotspot_Serialize
export type NearbyDevice = NearbyDevice_Serialize
export type OutboxEntry = OutboxEntry_Serialize
export type PairRequest = PairRequest_Serialize
export type Permissions = Permissions_Serialize
export type Placed = Placed_Serialize
export type Questions = Questions_Serialize
export type SendItem = SendItem_Serialize
export type Settings = Settings_Serialize
export type SettingsPatch = SettingsPatch_Deserialize
export type RecipientResult = RecipientResult_Serialize
export type TransferStatus = TransferStatus_Serialize
