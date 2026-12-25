# `x-drop-folder`: the folder a delivery comes from

An experiment for [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), as an app's own experiment (§11.7). Waft sends and takes it from the PeerDrop v2 move (#644). It is written so that any app can build it from this page alone. Once it has a second app, it moves into PeerDrop's specification as an experiment.

## Why

Some apps send by themselves: a folder on one device whose new files go to one peer, such as a scanner's output folder. Without a name for that folder, the receiver must ask about every file. With `x-drop-folder`, the receiver asks once ("Sara wants to keep sending you files from Scans"), and can take the folder's later deliveries without asking.

## The message

Both `hello`s list `x-drop-folder` on a persistent session (§4.2). Before the `offer` of a delivery from such a folder, the sender MAY open a control stream with this message:

```json
{
	"type": "x-drop-folder",
	"delivery_id": "d-6f1c…",
	"folder": { "id": "k3v9q2", "name": "Scans" }
}
```

- `delivery_id` is the one the `offer` that follows uses.
- `folder.id` stays the same for the folder's whole life, across restarts, so the receiver can tell one folder from another. It is ASCII letters and digits, at most 64 of them.
- `folder.name` is the folder's own name, for a person to read.

The receiver answers with `{"type": "x-drop-folder"}` once it has kept the folder, and with nothing when it refuses it. Either way, the sender then sends the `offer` as normal.

## What the receiver does

- It keeps the folders of at most 16 deliveries per connection, and refuses more.
- It treats both fields as untrusted data (§3.5). It drops every character of `id` that isn't an ASCII letter or digit and keeps the first 64; an `id` left empty is no folder. It shows `name` only after it removes hidden and control characters.
- It trusts the folder only from a peer it already knows, such as a paired device. From anyone else, the delivery is asked about as any other.
- The first delivery from a folder is asked about, naming the folder. A yes MAY be kept for that peer and `folder.id`, with the place the person chose: later deliveries from the folder then save there without asking, until the person stops it. A no is a `decline` with `user_declined`.
- A folder's yes never lets in a delivery from another peer, or from another folder of the same peer.

## What the sender does

- A `decline` with `user_declined` of a folder's delivery means the person said no: the sender stops sending from that folder until its owner starts it again. Any other refusal, such as `busy` or `no_answer`, leaves the folder sending.

A peer without `x-drop-folder` gets the files alone, and asks about each delivery as about any other.
