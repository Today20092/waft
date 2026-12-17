# `x-text`: a text's words ahead of its file

An experiment for [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), as an app's own experiment (§11.7). Waft sends and takes it from the PeerDrop v2 move (#643). It is written so that any app can build it from this page alone. Once it has a second app, it moves into PeerDrop's specification as an experiment.

## Why

PeerDrop v2 has no text item (§6.1): a pasted text goes as a small file, such as `Text.txt`. The receiver then sees only a file name until the person takes it. With `x-text`, the receiver shows the words in the offer, ready to copy, and still saves the file.

## The message

Both `hello`s list `x-text`, with `multi_transfer`, on a persistent session (§4.2). Before the `offer` of a delivery that holds text files, the sender MAY open a control stream with this message:

```json
{
	"type": "x-text",
	"delivery_id": "d-6f1c…",
	"texts": [{ "item": "a1b2c3d4e5f60718", "text": "pässword: hunter2" }]
}
```

- `delivery_id` is the one the `offer` that follows uses.
- Each entry of `texts` names an `item` of that offer by its `id`, and holds the item's whole content as UTF-8.
- The message fits effective `max_control_bytes`. A text longer than 32 KiB is left out of it: its file still goes.

The receiver answers with `{"type": "x-text"}` once it has kept the words, and with nothing when it refuses them. Either way, the sender then sends the `offer` as normal.

## What the receiver does

- It keeps the words of at most 16 deliveries per connection, and refuses more.
- When the `offer` comes, it shows an item's words only when their length in bytes equals the item's `size`. Otherwise it shows the file name alone.
- It treats the words as untrusted data (§3.5): text to show and copy, never a command or a link to open by itself.
- It saves the file as with any other item. The words never replace the file's bytes, and the file's hash is checked as usual.

A peer without `x-text` gets the file alone, as before.
